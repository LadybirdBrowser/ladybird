/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/Debug.h>
#include <AK/GenericShorthands.h>
#include <AK/Math.h>
#include <AK/NeverDestroyed.h>
#include <AK/NumericLimits.h>
#include <AK/Variant.h>
#include <LibUnicode/CharacterTypes.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/Display.h>
#include <LibWeb/CSS/InstalledStyle.h>
#include <LibWeb/CSS/LengthBox.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleValues/CalculatedStyleValue.h>
#include <LibWeb/CSS/StyleValues/LengthStyleValue.h>
#include <LibWeb/CSS/StyleValues/PercentageStyleValue.h>
#include <LibWeb/CSS/Units.h>
#include <LibWeb/CSS/ValueType.h>
#include <LibWeb/DOM/AbstractElement.h>
#include <LibWeb/DOM/CommitMessages.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/HTML/AttributeNames.h>
#include <LibWeb/HTML/FormAssociatedElement.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/HTMLTableCellElement.h>
#include <LibWeb/HTML/HTMLTableColElement.h>
#include <LibWeb/HTML/Numbers.h>
#include <LibWeb/Layout/Box.h>
#include <LibWeb/Layout/ImageProvider.h>
#include <LibWeb/Layout/LayoutRustBridge.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/Layout/TextNode.h>
#include <LibWeb/Layout/Viewport.h>
#include <LibWeb/MathML/AttributeNames.h>
#include <LibWeb/Painting/PaintableTypes.h>
#include <LibWeb/Painting/ScrollSnap.h>
#include <LibWeb/SVG/AttributeNames.h>
#include <LibWeb/SVG/FragmentIdentifier.h>
#include <LibWeb/SVG/SVGAngle.h>
#include <LibWeb/SVG/SVGCircleElement.h>
#include <LibWeb/SVG/SVGClipPathElement.h>
#include <LibWeb/SVG/SVGEllipseElement.h>
#include <LibWeb/SVG/SVGImageElement.h>
#include <LibWeb/SVG/SVGLength.h>
#include <LibWeb/SVG/SVGLineElement.h>
#include <LibWeb/SVG/SVGMaskElement.h>
#include <LibWeb/SVG/SVGPathElement.h>
#include <LibWeb/SVG/SVGPatternElement.h>
#include <LibWeb/SVG/SVGPolygonElement.h>
#include <LibWeb/SVG/SVGPolylineElement.h>
#include <LibWeb/SVG/SVGRectElement.h>
#include <LibWeb/SVG/SVGSVGElement.h>
#include <LibWeb/SVG/SVGTextElement.h>
#include <LibWeb/SVG/SVGTextPathElement.h>
#include <LibWeb/SVG/SVGTextPositioningElement.h>
#include <LibWeb/SVG/SVGUseElement.h>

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

static RustFFI::FfiSvgViewBox to_ffi_svg_view_box(SVG::ViewBox const& view_box)
{
    return {
        .min_x = view_box.min_x,
        .min_y = view_box.min_y,
        .width = view_box.width,
        .height = view_box.height,
    };
}

static RustFFI::FfiSvgLengthValue to_ffi_svg_length_value(Optional<SVG::SVGLengthValue> const& value)
{
    if (!value.has_value())
        return { .value = 0, .kind = RustFFI::SVG_LENGTH_KIND_NONE, .unit = 0 };
    switch (value->kind()) {
    case SVG::SVGLengthValue::Kind::Number:
        return { .value = value->value(), .kind = RustFFI::SVG_LENGTH_KIND_NUMBER, .unit = 0 };
    case SVG::SVGLengthValue::Kind::Length:
        return { .value = value->value(), .kind = RustFFI::SVG_LENGTH_KIND_LENGTH, .unit = static_cast<u8>(to_underlying(value->unit())) };
    case SVG::SVGLengthValue::Kind::Percentage:
        return { .value = value->value(), .kind = RustFFI::SVG_LENGTH_KIND_PERCENTAGE, .unit = 0 };
    }
    VERIFY_NOT_REACHED();
}

// The element an SVG reference names, as the style mirror's id index can answer for it: the URL's decoded fragment,
// interned as the atom the element's id is indexed under. Parsing a URL is document work rather than layout work, so a
// reference travels as an atom and the pass resolves it through the index instead of asking the document for the
// element.
// FIXME: A same-document fragment is all this carries, which is all SVG resolves today.
static CSS::StyleAtomID svg_reference_fragment_atom(DOM::Element& element, Optional<Utf16String> const& url_string)
{
    if (!url_string.has_value())
        return {};
    auto url = element.document().encoding_parse_url(*url_string);
    if (!url.has_value() || !url->fragment().has_value())
        return {};
    auto fragment = SVG::decode_fragment_identifier(*url->fragment());
    // `#` alone names no element, as no element answers to an empty id.
    if (fragment.is_empty())
        return {};
    return element.document().style_computer().style_engine().intern_atom(Utf16FlyString::from_utf16(fragment.utf16_view()));
}

// The same, for a reference a graphics element's style carries rather than its `href`.
// `SVGGraphicsElement::resolve_url_to_element(CSS::URL const&)` takes the text after the first `#` of the URL as
// written, with no base-URL resolution, so `url(other.svg#shape)` names `#shape` in this document. Reproduced here as
// written.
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

static CSS::StyleAtomID svg_style_reference_fragment_atom(DOM::Element& element, Optional<CSS::URL> const& url)
{
    auto fragment = svg_style_reference_fragment(url);
    if (!fragment.has_value())
        return {};
    return element.document().style_computer().style_engine().intern_atom(*fragment);
}

// The resources an SVG graphics element's style names. Read from the record's group payloads rather than
// through a materialized view: this runs for every SVG graphics element whose style record is replaced, and pinning a
// record to look at these properties is most of the cost of looking at them.
static Array<Optional<CSS::URL>, 7> svg_style_reference_urls(DOM::Element const& element, CSS::ComputedValuesFFI::StyleRecordGroups const* record_groups)
{
    if (!record_groups)
        return {};
    auto const& mask = CSS::style_record_group<CSS::ComputedValues::MaskValues>(record_groups);
    auto const& svg = CSS::style_record_group<CSS::ComputedValues::InheritedSVGValues>(record_groups);

    // https://svgwg.org/svg2-draft/painting.html#VertexMarkerProperties
    // AD-HOC: The spec says that markers apply to all shapes, but other browsers only support them on <line>,
    //          <polyline>, <polygon> and <path> - match that.
    bool const is_markable = element.is_svg_line_element() || element.is_svg_polyline_element() || element.is_svg_polygon_element() || element.is_svg_path_element();

    return {
        mask.mask_url_value(),
        mask.clip_path_value(),
        svg.fill_url_value(),
        svg.stroke_url_value(),
        is_markable ? svg.marker_start_url_value() : Optional<CSS::URL> {},
        is_markable ? svg.marker_mid_url_value() : Optional<CSS::URL> {},
        is_markable ? svg.marker_end_url_value() : Optional<CSS::URL> {},
    };
}

static Optional<CSS::URL> clip_path_url(CSS::ComputedValuesFFI::StyleRecordGroups const* record_groups)
{
    if (!record_groups)
        return {};
    return CSS::style_record_group<CSS::ComputedValues::MaskValues>(record_groups).clip_path_value();
}

static Optional<CSS::URL> css_box_clip_path_url(DOM::Element const& element, Optional<CSS::PseudoElement> pseudo_element = {})
{
    auto url = clip_path_url(element.style_record_groups(pseudo_element));
    if (!url.has_value() || url->url().starts_with('#'))
        return url;
    auto resolved_url = element.document().encoding_parse_url(url->url());
    if (!resolved_url.has_value() || !resolved_url->equals(element.document().url(), URL::ExcludeFragment::Yes))
        return {};
    return url;
}

static RustFFI::FfiSvgStyleReferences svg_style_reference_atoms(DOM::Element& element)
{
    if (!is<SVG::SVGElement>(element)) {
        RustFFI::FfiSvgStyleReferences references {};
        references.clip_path = svg_style_reference_fragment_atom(element, css_box_clip_path_url(element)).value();
        return references;
    }
    if (!is<SVG::SVGGraphicsElement>(element))
        return {};
    auto urls = svg_style_reference_urls(element, element.style_record_groups());
    auto atom = [&](Utf16FlyString const& id) -> u32 {
        return id.is_empty() ? 0 : element.document().style_computer().style_engine().intern_atom(id).value();
    };
    Array<Utf16FlyString, 3> marker_ids {
        svg_style_reference_fragment(urls[4]).value_or({}),
        svg_style_reference_fragment(urls[5]).value_or({}),
        svg_style_reference_fragment(urls[6]).value_or({}),
    };
    if (element.is_connected())
        static_cast<SVG::SVGElement&>(element).set_referenced_marker_ids(marker_ids);
    return {
        .mask = svg_style_reference_fragment_atom(element, urls[0]).value(),
        .clip_path = svg_style_reference_fragment_atom(element, urls[1]).value(),
        .fill = svg_style_reference_fragment_atom(element, urls[2]).value(),
        .stroke = svg_style_reference_fragment_atom(element, urls[3]).value(),
        .marker_start = atom(marker_ids[0]),
        .marker_mid = atom(marker_ids[1]),
        .marker_end = atom(marker_ids[2]),
    };
}

bool element_publishes_svg_style_references(DOM::Element const& element)
{
    return is<SVG::SVGGraphicsElement>(element) || !is<SVG::SVGElement>(element);
}

bool clip_path_is_url(CSS::InstalledStyle const& style)
{
    return clip_path_url(style.groups()).has_value();
}

static Optional<Utf16FlyString> css_box_clip_path_fragment(DOM::Element const& element, Optional<CSS::PseudoElement> pseudo_element = {})
{
    return svg_style_reference_fragment(css_box_clip_path_url(element, pseudo_element));
}

bool css_box_references_clip_path(DOM::Element const& element, Utf16FlyString const& id)
{
    return css_box_clip_path_fragment(element) == id
        || css_box_clip_path_fragment(element, CSS::PseudoElement::Before) == id
        || css_box_clip_path_fragment(element, CSS::PseudoElement::After) == id;
}

bool svg_style_references_differ(DOM::Element const& element, CSS::InstalledStyle const& old_style, CSS::InstalledStyle const& new_style)
{
    auto const* old_groups = old_style.groups();
    auto const* new_groups = new_style.groups();
    if (old_groups && new_groups
        && CSS::style_record_group_payload<CSS::ComputedValues::MaskValues::style_group_index>(old_groups) == CSS::style_record_group_payload<CSS::ComputedValues::MaskValues::style_group_index>(new_groups)
        && CSS::style_record_group_payload<CSS::ComputedValues::InheritedSVGValues::style_group_index>(old_groups) == CSS::style_record_group_payload<CSS::ComputedValues::InheritedSVGValues::style_group_index>(new_groups))
        return false;

    if (!is<SVG::SVGElement>(element)) {
        auto old_url = clip_path_url(old_groups);
        auto new_url = clip_path_url(new_groups);
        return old_url.has_value() != new_url.has_value() || (old_url.has_value() && old_url->url() != new_url->url());
    }

    auto old_urls = svg_style_reference_urls(element, old_groups);
    auto new_urls = svg_style_reference_urls(element, new_groups);
    for (size_t i = 0; i < old_urls.size(); ++i) {
        if (old_urls[i].has_value() != new_urls[i].has_value())
            return true;
        if (old_urls[i].has_value() && old_urls[i]->url() != new_urls[i]->url())
            return true;
    }
    return false;
}

RustFFI::FfiSvgAttributeFacts svg_geometry_facts(DOM::Element const& element)
{
    RustFFI::FfiSvgAttributeFacts facts {};
    if (is<SVG::SVGPathElement>(element))
        facts.geometry_kind = RustFFI::SVG_GEOMETRY_KIND_PATH;
    else if (is<SVG::SVGRectElement>(element))
        facts.geometry_kind = RustFFI::SVG_GEOMETRY_KIND_RECT;
    else if (is<SVG::SVGCircleElement>(element))
        facts.geometry_kind = RustFFI::SVG_GEOMETRY_KIND_CIRCLE;
    else if (is<SVG::SVGEllipseElement>(element))
        facts.geometry_kind = RustFFI::SVG_GEOMETRY_KIND_ELLIPSE;
    else if (is<SVG::SVGPolylineElement>(element))
        facts.geometry_kind = RustFFI::SVG_GEOMETRY_KIND_POLYLINE;
    else if (is<SVG::SVGPolygonElement>(element))
        facts.geometry_kind = RustFFI::SVG_GEOMETRY_KIND_POLYGON;
    else if (auto const* line_element = as_if<SVG::SVGLineElement>(element)) {
        facts.geometry_kind = RustFFI::SVG_GEOMETRY_KIND_LINE;
        facts.line_x1 = to_ffi_number_percentage(line_element->x1_value());
        facts.line_y1 = to_ffi_number_percentage(line_element->y1_value());
        facts.line_x2 = to_ffi_number_percentage(line_element->x2_value());
        facts.line_y2 = to_ffi_number_percentage(line_element->y2_value());
    }
    if (auto const* geometry_element = as_if<SVG::SVGGeometryElement>(element)) {
        if (auto path_length = geometry_element->author_path_length(); path_length.has_value()) {
            facts.has_path_length = true;
            facts.path_length = *path_length;
        }
    }
    return facts;
}

ReadonlySpan<Gfx::FloatPoint> svg_shape_points(DOM::Element const& element)
{
    if (auto const* polygon = as_if<SVG::SVGPolygonElement>(element))
        return polygon->points();
    if (auto const* polyline = as_if<SVG::SVGPolylineElement>(element))
        return polyline->points();
    return {};
}

// The SVG attributes an element parses, as the layout stage reads them.
static RustFFI::FfiSvgAttributeFacts build_svg_attribute_facts(DOM::Element& dom_node)
{
    auto const* svg_element = as_if<SVG::SVGElement>(dom_node);
    if (!svg_element)
        return {};
    auto const* fit_to_view_box = svg_element->fit_to_view_box();

    Optional<SVG::ViewBox> active_view_box;
    if (auto const* svg_graphics_element = as_if<SVG::SVGGraphicsElement>(dom_node))
        active_view_box = svg_graphics_element->active_view_box();
    else if (fit_to_view_box)
        active_view_box = fit_to_view_box->view_box();

    SVG::PreserveAspectRatio preserve_aspect_ratio {};
    if (fit_to_view_box)
        preserve_aspect_ratio = fit_to_view_box->preserve_aspect_ratio().value_or(SVG::PreserveAspectRatio {});
    else if (is<SVG::SVGMaskElement>(dom_node) || is<SVG::SVGClipPathElement>(dom_node))
        preserve_aspect_ratio = { SVG::PreserveAspectRatio::Align::None, {} };

    SVG::SVGUnits content_units {};
    SVG::SVGUnits pattern_units {};
    SVG::SVGUnits mask_units {};
    SVG::NumberPercentage mask_x = SVG::NumberPercentage::create_number(0);
    SVG::NumberPercentage mask_y = SVG::NumberPercentage::create_number(0);
    SVG::NumberPercentage mask_width = SVG::NumberPercentage::create_number(0);
    SVG::NumberPercentage mask_height = SVG::NumberPercentage::create_number(0);
    SVG::NumberPercentage pattern_width = SVG::NumberPercentage::create_number(0);
    SVG::NumberPercentage pattern_height = SVG::NumberPercentage::create_number(0);
    if (auto const* mask_element = as_if<SVG::SVGMaskElement>(dom_node)) {
        content_units = mask_element->mask_content_units();
        mask_units = mask_element->mask_units();
        mask_x = mask_element->mask_x();
        mask_y = mask_element->mask_y();
        mask_width = mask_element->mask_width();
        mask_height = mask_element->mask_height();
    } else if (auto const* clip_path_element = as_if<SVG::SVGClipPathElement>(dom_node))
        content_units = clip_path_element->clip_path_units();
    else if (auto const* pattern_element = as_if<SVG::SVGPatternElement>(dom_node)) {
        content_units = pattern_element->pattern_content_units();
        pattern_units = pattern_element->pattern_units();
        pattern_width = pattern_element->pattern_width();
        pattern_height = pattern_element->pattern_height();
    }

    auto geometry = svg_geometry_facts(dom_node);

    SVG::SVGTextContentElement::ParsedTextLength text_length;
    if (auto const* text_positioning_element = as_if<SVG::SVGTextPositioningElement>(dom_node)) {
        text_length = text_positioning_element->parsed_text_length();
    }

    CSS::StyleAtomID reference_fragment;
    SVG::NumberPercentage start_offset = SVG::NumberPercentage::create_number(0);
    if (auto const* text_path_element = as_if<SVG::SVGTextPathElement>(dom_node)) {
        reference_fragment = svg_reference_fragment_atom(dom_node, text_path_element->href_attribute_value());
        start_offset = text_path_element->parsed_start_offset().value_or(start_offset);
    } else if (auto const* pattern_element = as_if<SVG::SVGPatternElement>(dom_node)) {
        // The pattern a <pattern> inherits its content and attributes from. An empty href names nothing, rather than
        // naming the document's own fragment.
        auto link = pattern_element->href_attribute_value();
        if (link.has_value() && !link->is_empty())
            reference_fragment = svg_reference_fragment_atom(dom_node, link);
    }

    // The resources an element's style names. They live with the presentation attributes because both are read as a
    // box is built, but they change with the element's style rather than with an attribute, so they have a
    // republication of their own.
    auto style_references = svg_style_reference_atoms(dom_node);

    // What an <svg>'s natural size is negotiated from: its width and height where they are a <length>, which layout
    // resolves against the box's style, and the aspect ratio its active SVG view or viewBox gives it.
    RustFFI::FfiSvgLengthValue natural_width { .value = 0, .kind = RustFFI::SVG_LENGTH_KIND_NONE, .unit = 0 };
    RustFFI::FfiSvgLengthValue natural_height { .value = 0, .kind = RustFFI::SVG_LENGTH_KIND_NONE, .unit = 0 };
    Optional<CSSPixelFraction> view_box_aspect_ratio;
    if (auto const* svg_element = as_if<SVG::SVGSVGElement>(dom_node)) {
        auto to_ffi_length = [](Optional<CSS::Length> const& length) -> RustFFI::FfiSvgLengthValue {
            if (!length.has_value())
                return { .value = 0, .kind = RustFFI::SVG_LENGTH_KIND_NONE, .unit = 0 };
            return { .value = length->raw_value(), .kind = RustFFI::SVG_LENGTH_KIND_LENGTH, .unit = static_cast<u8>(to_underlying(length->unit())) };
        };
        natural_width = to_ffi_length(svg_element->width_attribute_length());
        natural_height = to_ffi_length(svg_element->height_attribute_length());
        view_box_aspect_ratio = SVG::SVGSVGElement::view_box_natural_aspect_ratio(*svg_element);
    }

    RustFFI::FfiSvgMarkerAttributes marker {};
    if (dom_node.is_svg_marker_element()) {
        auto marker_length = [&](Utf16FlyString const& name, float initial) {
            auto value = SVG::SVGLength::parse_scalar_value(dom_node.get_attribute_value(name));
            return to_ffi_svg_length_value(value.value_or(SVG::SVGLengthValue::number(initial)));
        };
        marker.width = marker_length(SVG::AttributeNames::markerWidth, 3);
        marker.height = marker_length(SVG::AttributeNames::markerHeight, 3);
        marker.ref_x = marker_length(SVG::AttributeNames::refX, 0);
        marker.ref_y = marker_length(SVG::AttributeNames::refY, 0);
        marker.units = dom_node.get_attribute_value(SVG::AttributeNames::markerUnits) == "userSpaceOnUse"sv
            ? RustFFI::FfiSvgMarkerUnits::UserSpaceOnUse
            : RustFFI::FfiSvgMarkerUnits::StrokeWidth;
        auto orient = dom_node.get_attribute_value(SVG::AttributeNames::orient);
        if (orient == "auto"sv)
            marker.orientation.tag = RustFFI::FfiSvgMarkerOrientation::Tag::Auto;
        else if (orient == "auto-start-reverse"sv)
            marker.orientation.tag = RustFFI::FfiSvgMarkerOrientation::Tag::AutoStartReverse;
        else if (auto angle = SVG::SVGAngle::parse(orient); angle.has_value())
            marker.orientation.angle.radians = static_cast<float>(CSS::ratio_between_units(angle->unit.value_or(CSS::AngleUnit::Deg), CSS::AngleUnit::Rad) * angle->factor);
    }

    return {
        .is_graphics_element = is<SVG::SVGGraphicsElement>(dom_node),
        .is_use_element = is<SVG::SVGUseElement>(dom_node),
        .is_text_element = is<SVG::SVGTextElement>(dom_node),
        .is_fit_to_view_box = fit_to_view_box != nullptr,
        .has_active_view_box = active_view_box.has_value(),
        .active_view_box = active_view_box.has_value() ? to_ffi_svg_view_box(*active_view_box) : RustFFI::FfiSvgViewBox {},
        .preserve_aspect_ratio_align = static_cast<u8>(to_underlying(preserve_aspect_ratio.align)),
        .preserve_aspect_ratio_meet_or_slice = static_cast<u8>(to_underlying(preserve_aspect_ratio.meet_or_slice)),
        .content_units = static_cast<u8>(to_underlying(content_units)),
        .pattern_units = static_cast<u8>(to_underlying(pattern_units)),
        .pattern_width = to_ffi_number_percentage(pattern_width),
        .pattern_height = to_ffi_number_percentage(pattern_height),
        .mask_units = static_cast<u8>(to_underlying(mask_units)),
        .mask_x = to_ffi_number_percentage(mask_x),
        .mask_y = to_ffi_number_percentage(mask_y),
        .mask_width = to_ffi_number_percentage(mask_width),
        .mask_height = to_ffi_number_percentage(mask_height),
        .geometry_kind = geometry.geometry_kind,
        .line_x1 = geometry.line_x1,
        .line_y1 = geometry.line_y1,
        .line_x2 = geometry.line_x2,
        .line_y2 = geometry.line_y2,
        .has_path_length = geometry.has_path_length,
        .path_length = geometry.path_length,
        .text_length = to_ffi_svg_length_value(text_length.text_length),
        .text_length_adjusts_glyphs = text_length.adjusts_glyphs,
        .reference_fragment_atom = reference_fragment.value(),
        .style_references = style_references,
        .before_clip_path_reference_atom = 0,
        .after_clip_path_reference_atom = 0,
        .text_path_start_offset = to_ffi_number_percentage(start_offset),
        .natural_width = natural_width,
        .natural_height = natural_height,
        .has_view_box_aspect_ratio = view_box_aspect_ratio.has_value(),
        .view_box_aspect_ratio_numerator = view_box_aspect_ratio.has_value() ? view_box_aspect_ratio->numerator() : 0,
        .view_box_aspect_ratio_denominator = view_box_aspect_ratio.has_value() ? view_box_aspect_ratio->denominator() : 0,
        .marker = marker,
    };
}

// The answer moves only when the focused area does, or when a node arrives in the focused control's shadow tree, and a
// node in no user agent shadow tree never holds it, so the published set holds one control's shadow tree at a time.
void publish_is_in_focused_text_control(DOM::Node const& node)
{
    auto identity = Node::style_node_of(&node);
    if (identity.value() == 0)
        return;
    auto shadow_root = node.containing_shadow_root();
    auto value = shadow_root
        && shadow_root->is_user_agent_internal()
        && is<HTML::FormAssociatedTextControlElement>(shadow_root->host())
        && shadow_root->host()->is_focused();
    auto* arena = const_cast<DOM::Document&>(node.document()).layout_node_arena_if_created();
    if (!arena) {
        if (!value)
            return;
        arena = &const_cast<DOM::Document&>(node.document()).layout_node_arena();
    }
    RustFFI::render_state_set_identity_in_focused_text_control(arena->host(), identity.value(), value);
}

void publish_element_scroll_offset(DOM::Element const& element)
{
    if (element.style_node_id().value() == 0)
        return;
    auto& document = const_cast<DOM::Document&>(element.document());
    auto offset = element.scroll_offset({});
    // Nothing has scrolled anything before a layout tree exists, so there is no offset to forget.
    if (!document.layout_node_arena_if_created() && offset.is_zero())
        return;
    RustFFI::render_state_set_element_scroll_offset(document.layout_node_arena().host(), element.style_node_id().value(), offset);
}

void publish_writing_suggestion(DOM::Document& document, DOM::Text const* text, size_t offset, Utf16View remainder)
{
    // A text node without a style node identity has no box to show a suggestion in, so it publishes that none shows.
    auto identity = text ? text->style_node_id().value() : 0;
    // Nothing is published before a layout tree exists, so there's nothing to withdraw.
    if (identity == 0 && !document.layout_node_arena_if_created())
        return;
    Vector<u16> code_units;
    code_units.ensure_capacity(remainder.length_in_code_units());
    for (size_t i = 0; i < remainder.length_in_code_units(); ++i)
        code_units.unchecked_append(remainder.code_unit_at(i));
    RustFFI::render_state_set_writing_suggestion(document.layout_node_arena().host(), identity, offset, code_units.span());
}

// https://html.spec.whatwg.org/multipage/tables.html#dom-colgroup-span
// NB: The span of a column or column group element, which the table forming algorithm reads, is the value its span IDL
//     attribute reflects.
static WebIDL::UnsignedLong table_column_span(HTML::HTMLTableColElement const& column)
{
    // The span IDL attribute must reflect the content attribute of the same name. It is clamped to the range [1, 1000], and its default value is 1.
    if (auto span_string = column.get_attribute(HTML::AttributeNames::span); span_string.has_value()) {
        if (auto span_digits = HTML::parse_non_negative_integer_digits(*span_string); span_digits.has_value()) {
            auto span = span_digits->to_number<i64>();
            // NB: If span has no value at this point, its magnitude is larger than NumericLimits<i64>::max(). The digits
            //     can have a minus sign in front of leading zeros, and a negative value is clamped to 1 like any other.
            if (!span.has_value())
                return span_digits->code_unit_at(0) == '-' ? 1 : 1000;
            return clamp(*span, 1, 1000);
        }
    }
    return 1;
}

void publish_table_spans(DOM::Element const& element)
{
    if (element.style_node_id().value() == 0)
        return;
    u16 column_span = 1;
    u16 row_span = 1;
    if (auto const* cell = as_if<HTML::HTMLTableCellElement>(element)) {
        column_span = static_cast<u16>(HTML::table_cell_column_span(cell->get_attribute(HTML::AttributeNames::colspan)));
        row_span = static_cast<u16>(HTML::table_cell_row_span(cell->get_attribute(HTML::AttributeNames::rowspan)));
    } else if (auto const* column = as_if<HTML::HTMLTableColElement>(element)) {
        column_span = static_cast<u16>(table_column_span(*column));
    } else {
        return;
    }
    CSS::StyleEngineFFI::style_engine_set_element_table_spans(const_cast<DOM::Document&>(element.document()).style_computer().style_engine().host(), element.style_node_id(), column_span, row_span);
}

// The publication is keyed by the element's style node rather than by a row, because an element that draws nothing
// itself has no row at all, while a mask, a clip or a pattern has one row per referencing element.
void publish_svg_attribute_facts(DOM::Element& element)
{
    VERIFY(element.style_node_id() != 0);
    auto points = svg_shape_points(element);
    Vector<RustFFI::FfiSvgTextPosition> text_positions;
    if (auto const* text_element = as_if<SVG::SVGTextPositioningElement>(element)) {
        auto positioning = text_element->parsed_text_positioning();
        auto length = max(max(positioning.x.size(), positioning.y.size()), max(positioning.dx.size(), positioning.dy.size()));
        text_positions.ensure_capacity(length);
        auto value_at = [](auto const& values, size_t index) {
            return index < values.size() ? to_ffi_svg_length_value(values[index]) : RustFFI::FfiSvgLengthValue {};
        };
        for (size_t index = 0; index < length; ++index) {
            text_positions.unchecked_append({
                .x = value_at(positioning.x, index),
                .y = value_at(positioning.y, index),
                .dx = value_at(positioning.dx, index),
                .dy = value_at(positioning.dy, index),
            });
        }
    }
    static_assert(sizeof(Gfx::FloatPoint) == sizeof(RustFFI::FfiFloatPoint));
    RustFFI::render_state_set_svg_attribute_facts(
        element.document().layout_node_arena().host(),
        element.style_node_id().value(),
        build_svg_attribute_facts(element),
        ReadonlySpan<RustFFI::FfiFloatPoint> { reinterpret_cast<RustFFI::FfiFloatPoint const*>(points.data()), points.size() },
        text_positions.span());
}

// The unit of a published MathML length. Mirrors Rust `math_length_unit`.
enum class MathLengthUnit : u8 {
    Absent,
    Px,
    Em,
    Ex,
    Percentage,
};

// The value of a published MathML boolean attribute. Mirrors Rust `math_boolean`.
enum class MathBoolean : u8 {
    Absent,
    True,
    False,
};

static RustFFI::FfiMathLength math_length_attribute(DOM::Element const& element, Utf16FlyString const& name)
{
    auto value = element.attribute(name);
    if (!value.has_value())
        return {};
    auto style_value = parse_css_type(CSS::Parser::ParsingParams { element.document() }, value->utf16_view(), CSS::ValueType::LengthPercentage);
    if (!style_value)
        return {};
    if (style_value->is_percentage())
        return { to_underlying(MathLengthUnit::Percentage), static_cast<float>(style_value->as_percentage().percentage().value()) };
    if (!style_value->is_length())
        return {};
    auto const& length = style_value->as_length().length();
    if (length.is_absolute())
        return { to_underlying(MathLengthUnit::Px), static_cast<float>(length.absolute_length_to_px_without_rounding()) };
    if (length.unit() == CSS::LengthUnit::Em)
        return { to_underlying(MathLengthUnit::Em), static_cast<float>(length.raw_value()) };
    if (length.unit() == CSS::LengthUnit::Ex)
        return { to_underlying(MathLengthUnit::Ex), static_cast<float>(length.raw_value()) };
    // FIXME: Publish the other relative lengths, which resolve against the box that reads them.
    return {};
}

static u8 math_boolean_attribute(DOM::Element const& element, Utf16FlyString const& name)
{
    auto value = element.attribute(name);
    if (!value.has_value())
        return to_underlying(MathBoolean::Absent);
    if (value->equals_ignoring_ascii_case("true"sv))
        return to_underlying(MathBoolean::True);
    if (value->equals_ignoring_ascii_case("false"sv))
        return to_underlying(MathBoolean::False);
    return to_underlying(MathBoolean::Absent);
}

// https://w3c.github.io/mathml-core/#dfn-form
static u8 math_form_attribute(DOM::Element const& element)
{
    auto value = element.attribute(MathML::AttributeNames::form);
    if (!value.has_value())
        return 0;
    // The corresponding form attribute on the <mo> element, if present, must be an ASCII case-insensitive match to
    // one of these values.
    // NB: The published form is one plus Rust's `OperatorForm`.
    if (value->equals_ignoring_ascii_case("infix"sv))
        return 1;
    if (value->equals_ignoring_ascii_case("prefix"sv))
        return 2;
    if (value->equals_ignoring_ascii_case("postfix"sv))
        return 3;
    return 0;
}

void publish_math_attribute_facts(DOM::Element const& element)
{
    if (element.style_node_id().value() == 0)
        return;
    namespace AttributeNames = MathML::AttributeNames;
    RustFFI::FfiMathAttributeFacts facts {
        .width = math_length_attribute(element, AttributeNames::width),
        .height = math_length_attribute(element, AttributeNames::height),
        .depth = math_length_attribute(element, AttributeNames::depth),
        .lspace = math_length_attribute(element, AttributeNames::lspace),
        .rspace = math_length_attribute(element, AttributeNames::rspace),
        .voffset = math_length_attribute(element, AttributeNames::voffset),
        .linethickness = math_length_attribute(element, AttributeNames::linethickness),
        .minsize = math_length_attribute(element, AttributeNames::minsize),
        .maxsize = math_length_attribute(element, AttributeNames::maxsize),
        .form = math_form_attribute(element),
        .stretchy = math_boolean_attribute(element, AttributeNames::stretchy),
        .symmetric = math_boolean_attribute(element, AttributeNames::symmetric),
        .largeop = math_boolean_attribute(element, AttributeNames::largeop),
        .movablelimits = math_boolean_attribute(element, AttributeNames::movablelimits),
        .accent = math_boolean_attribute(element, AttributeNames::accent),
        .accentunder = math_boolean_attribute(element, AttributeNames::accentunder),
    };
    RustFFI::render_state_set_math_attribute_facts(const_cast<DOM::Document&>(element.document()).layout_node_arena().host(), element.style_node_id().value(), facts);
}

// Republished on its own when an element's style record is replaced: the presentation attributes it sits beside are
// unchanged, and parsing all of them again for these names would make every style change on every SVG element pay for
// it.
void publish_svg_style_references(DOM::Element& element)
{
    VERIFY(element.style_node_id() != 0);
    if (!is<SVG::SVGElement>(element)) {
        if (auto fragment = css_box_clip_path_fragment(element); fragment.has_value())
            element.document().register_css_box_clip_path_referrer(*fragment, element);
    }
    RustFFI::render_state_set_svg_style_references(element.document().layout_node_arena().host(), element.style_node_id().value(), svg_style_reference_atoms(element));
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
        element.document().register_css_box_clip_path_referrer(*fragment, element);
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
    static_assert(to_underlying(SVG::PreserveAspectRatio::Align::None) == 0);
    static_assert(to_underlying(SVG::PreserveAspectRatio::Align::xMinYMin) == 1);
    static_assert(to_underlying(SVG::PreserveAspectRatio::Align::xMidYMin) == 2);
    static_assert(to_underlying(SVG::PreserveAspectRatio::Align::xMaxYMin) == 3);
    static_assert(to_underlying(SVG::PreserveAspectRatio::Align::xMinYMid) == 4);
    static_assert(to_underlying(SVG::PreserveAspectRatio::Align::xMidYMid) == 5);
    static_assert(to_underlying(SVG::PreserveAspectRatio::Align::xMaxYMid) == 6);
    static_assert(to_underlying(SVG::PreserveAspectRatio::Align::xMinYMax) == 7);
    static_assert(to_underlying(SVG::PreserveAspectRatio::Align::xMidYMax) == 8);
    static_assert(to_underlying(SVG::PreserveAspectRatio::Align::xMaxYMax) == 9);
    static_assert(to_underlying(SVG::PreserveAspectRatio::MeetOrSlice::Meet) == 0);
    static_assert(to_underlying(SVG::PreserveAspectRatio::MeetOrSlice::Slice) == 1);
    static_assert(to_underlying(SVG::SVGUnits::ObjectBoundingBox) == 0);
    static_assert(to_underlying(SVG::SVGUnits::UserSpaceOnUse) == 1);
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

extern "C" WEB_API Web::Layout::RustFFI::FfiCodePointCategoryFacts ladybird_layout_code_point_category_facts(u32 code_point)
{
    static auto const ps = Unicode::general_category_from_string("Ps"sv).value();
    static auto const pd = Unicode::general_category_from_string("Pd"sv).value();
    return {
        .is_space_separator = Unicode::code_point_has_space_separator_general_category(code_point),
        .is_punctuation = Unicode::code_point_has_punctuation_general_category(code_point),
        .is_letter = Unicode::code_point_has_letter_general_category(code_point),
        .is_number = Unicode::code_point_has_number_general_category(code_point),
        .is_symbol = Unicode::code_point_has_symbol_general_category(code_point),
        .is_open_punctuation = Unicode::code_point_has_general_category(code_point, ps),
        .is_dash_punctuation = Unicode::code_point_has_general_category(code_point, pd),
    };
}

extern "C" WEB_API void ladybird_layout_node_shell_destroy(void* shell)
{
    Web::Layout::Node::delete_arena_owned_shell(*static_cast<Web::Layout::Node*>(shell));
}

extern "C" WEB_API void ladybird_layout_owned_image_provider_destroy(void* image_provider)
{
    delete static_cast<Web::Layout::ImageProvider*>(image_provider);
}

extern "C" WEB_API void ladybird_layout_owned_image_provider_notify_detach(void* image_provider)
{
    static_cast<Web::Layout::ImageProvider*>(image_provider)->layout_node_was_detached();
}

extern "C" WEB_API void ladybird_layout_image_observers_destroy(void* image_observers)
{
    delete static_cast<Web::Layout::NodeWithStyle::ImageObserverSlots*>(image_observers);
}
