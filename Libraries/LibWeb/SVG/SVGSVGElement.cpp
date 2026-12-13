/*
 * Copyright (c) 2020, Matthew Olsson <matthewcolsson@gmail.com>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleValues/LengthStyleValue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/StaticNodeList.h>
#include <LibWeb/Geometry/DOMPoint.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>
#include <LibWeb/SVG/AttributeNames.h>
#include <LibWeb/SVG/FragmentIdentifier.h>
#include <LibWeb/SVG/ParserRustFFI.h>
#include <LibWeb/SVG/SVGSVGElement.h>
#include <LibWeb/SVG/SVGViewElement.h>

namespace Web::SVG {

SVGSVGElement::SVGSVGElement(DOM::RustMadePrefix prefix)
    : SVGGraphicsElement(prefix)
{
}

void SVGSVGElement::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_current_translate);
    visitor.visit(m_active_view_element);
}

void SVGSVGElement::inserted()
{
    Base::inserted();
    DOM::RustFFI::rust_dom_run_class_insertion_steps(this);
}

void SVGSVGElement::adopted_from(DOM::Document& old_document)
{
    Base::adopted_from(old_document);
    DOM::RustFFI::rust_dom_run_class_adopting_steps(this, &old_document);
}

void SVGSVGElement::moved_from(IsSubtreeRoot is_subtree_root, GC::Ptr<Node> old_ancestor)
{
    Base::moved_from(is_subtree_root, old_ancestor);
    DOM::RustFFI::rust_dom_run_class_moving_steps(this, is_subtree_root, old_ancestor.ptr());
}

Optional<CSS::Length> SVGSVGElement::width_attribute_length() const
{
    if (m_cached_width_attribute_length.has_value())
        return *m_cached_width_attribute_length;

    auto parsing_context = CSS::Parser::ParsingParams { document(), CSS::Parser::ParsingMode::SVGPresentationAttribute };
    auto width_attribute = attribute(SVG::AttributeNames::width);

    // NB: If the `width` attribute is an empty string, WebKit and Blink treat it as 100% while Firefox does not (the
    //     spec is unclear); a percentage never contributes here either way, so nothing distinguishes it from any other
    //     non-<length> value.
    Optional<CSS::Length> result;
    if (auto width_value = parse_css_value(parsing_context, width_attribute.value_or({}), CSS::PropertyID::Width)) {
        if (width_value->is_length())
            result = width_value->as_length().length();
    }

    m_cached_width_attribute_length = result;
    return result;
}

Optional<CSS::Length> SVGSVGElement::height_attribute_length() const
{
    if (m_cached_height_attribute_length.has_value())
        return *m_cached_height_attribute_length;

    auto parsing_context = CSS::Parser::ParsingParams { document(), CSS::Parser::ParsingMode::SVGPresentationAttribute };
    auto height_attribute = attribute(SVG::AttributeNames::height);

    // NB: See the `width` note above; an empty string `height` likewise never contributes a <length>.
    Optional<CSS::Length> result;
    if (auto height_value = parse_css_value(parsing_context, height_attribute.value_or({}), CSS::PropertyID::Height)) {
        if (height_value->is_length())
            result = height_value->as_length().length();
    }

    m_cached_height_attribute_length = result;
    return result;
}

void SVGSVGElement::attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    Base::attribute_changed(name, old_value, value, namespace_);

    if (name.equals_ignoring_ascii_case(SVG::AttributeNames::width)) {
        m_cached_width_attribute_length = {};
        update_fallback_view_box_for_svg_as_image();
    }
    if (name.equals_ignoring_ascii_case(SVG::AttributeNames::height)) {
        m_cached_height_attribute_length = {};
        update_fallback_view_box_for_svg_as_image();
    }
}

void SVGSVGElement::children_changed(ChildrenChangedMetadata const&)
{
    // FIXME: Add support for the other types of SVG fragment identifier, and for the preserveAspectRatio, transform
    //        and zoomAndPan of a view specification.
    //        See: https://svgwg.org/svg2-draft/linking.html#LinksIntoSVG
    if (auto url = document().url(); url.fragment().has_value()) {
        auto fragment = decode_fragment_identifier(*url.fragment());
        bool has_view_box = false;
        Layout::RustFFI::FfiSvgViewBox view_box {};
        auto fragment_view = fragment.utf16_view();
        RustFFI::FfiUtf16View ffi_fragment {
            .latin1 = fragment_view.has_latin1_storage() ? fragment_view.latin1_span().data() : nullptr,
            .utf16 = fragment_view.has_latin1_storage() ? nullptr : reinterpret_cast<u16 const*>(fragment_view.utf16_span().data()),
            .length = fragment_view.length_in_code_units(),
        };
        if (RustFFI::rust_parse_svg_view_specification(ffi_fragment, &has_view_box, &view_box.min_x, &view_box.min_y, &view_box.width, &view_box.height)) {
            set_active_view({}, has_view_box ? Optional<Layout::RustFFI::FfiSvgViewBox> { view_box } : OptionalNone {});
            return;
        }
        if (auto referenced_element = get_element_by_id(fragment)) {
            if (auto* view_element = as_if<SVGViewElement>(*referenced_element)) {
                set_active_view(*view_element, {});
                return;
            }
        }
        set_active_view({}, {});
    }
}

void SVGSVGElement::update_fallback_view_box_for_svg_as_image()
{
    // AD-HOC: This creates a fallback viewBox for SVGs used as images.
    //         If the <svg> element has width and height, but no viewBox,
    //         we fall back to a synthetic viewBox="0 0 width height".

    Optional<double> width;
    Optional<double> height;

    auto resolution_context = CSS::Length::ResolutionContext::for_document(document());

    if (auto width_length = width_attribute_length(); width_length.has_value())
        width = width_length->to_px(resolution_context).to_double();

    if (auto height_length = height_attribute_length(); height_length.has_value())
        height = height_length->to_px(resolution_context).to_double();

    if (width.has_value() && width.value() > 0 && height.has_value() && height.value() > 0) {
        m_fallback_view_box_for_svg_as_image = Layout::RustFFI::FfiSvgViewBox { .min_x = 0, .min_y = 0, .width = width.value(), .height = height.value() };
    } else {
        m_fallback_view_box_for_svg_as_image = {};
    }
}

// The active view is the one input to the published attribute facts that no attribute of this element names, so
// changing it republishes them.
void SVGSVGElement::set_active_view(GC::Ptr<SVGViewElement> view_element, Optional<Layout::RustFFI::FfiSvgViewBox> view_specification_view_box)
{
    auto same_view_box = [](Optional<Layout::RustFFI::FfiSvgViewBox> const& a, Optional<Layout::RustFFI::FfiSvgViewBox> const& b) {
        if (a.has_value() != b.has_value())
            return false;
        return !a.has_value()
            || (a->min_x == b->min_x && a->min_y == b->min_y && a->width == b->width && a->height == b->height);
    };
    if (m_active_view_element == view_element
        && same_view_box(m_view_specification_view_box, view_specification_view_box))
        return;
    m_active_view_element = view_element;
    m_view_specification_view_box = view_specification_view_box;
    publish_svg_attribute_facts();
}

Optional<Layout::RustFFI::FfiSvgViewBox> SVGSVGElement::active_view_box_of_svg_view() const
{
    if (m_view_specification_view_box.has_value())
        return m_view_specification_view_box;
    Layout::RustFFI::FfiSvgViewBox view_box;
    if (m_active_view_element && Layout::RustFFI::rust_svg_view_box(m_active_view_element.ptr(), &view_box))
        return view_box;
    return {};
}

Optional<Layout::RustFFI::FfiSvgViewBox> SVGSVGElement::view_box() const
{
    Layout::RustFFI::FfiSvgViewBox view_box;
    if (!Layout::RustFFI::rust_svg_view_box(this, &view_box))
        return {};
    return view_box;
}

Optional<Layout::RustFFI::FfiSvgViewBox> SVGSVGElement::active_view_box() const
{
    if (auto view_box = active_view_box_of_svg_view(); view_box.has_value())
        return view_box;

    if (auto view_box = this->view_box(); view_box.has_value())
        return view_box;

    // NOTE: If the parent is a document, we're an <svg> element used as an image.
    if (parent() && parent()->is_document() && m_fallback_view_box_for_svg_as_image.has_value())
        return m_fallback_view_box_for_svg_as_image;

    return {};
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__currentTranslate
// On getting currentTranslate, the SVGSVGElement object's current translate point object is returned.
GC::Ref<Geometry::DOMPointReadOnly> SVGSVGElement::current_translate() const
{
    if (!m_current_translate)
        m_current_translate = Geometry::DOMPointReadOnly::create();
    return *m_current_translate;
}

GC::Ref<DOM::NodeList> SVGSVGElement::get_intersection_list() const
{
    dbgln("(STUBBED) SVGSVGElement::get_intersection_list(). Called on: {}", debug_description());
    return DOM::StaticNodeList::create(ReadonlySpan<GC::Ref<DOM::Node>> {});
}

GC::Ref<DOM::NodeList> SVGSVGElement::get_enclosure_list() const
{
    dbgln("(STUBBED) SVGSVGElement::get_enclosure_list(). Called on: {}", debug_description());
    return DOM::StaticNodeList::create(ReadonlySpan<GC::Ref<DOM::Node>> {});
}

// https://www.w3.org/TR/SVG2/coords.html#SizingSVGInCSS
Optional<CSSPixelFraction> SVGSVGElement::view_box_natural_aspect_ratio(SVGSVGElement const& svg_root)
{
    // 2. If an SVG View is active:
    if (auto active_view_box = svg_root.active_view_box_of_svg_view(); active_view_box.has_value()) {
        // 1. let viewbox be the viewbox defined by the active SVG View
        auto view_box = active_view_box.value();

        // 2. return viewbox.width / viewbox.height
        if (view_box.width != 0 && view_box.height != 0)
            return view_box.width / view_box.height;

        return {};
    }

    // 3. If the ‘viewBox’ on the ‘svg’ element is correctly specified:
    if (auto view_box = svg_root.view_box(); view_box.has_value()) {
        // 1. let viewbox be the viewbox defined by the ‘viewBox’ attribute on the ‘svg’ element
        auto const& viewbox = view_box.value();

        // 2. return viewbox.width / viewbox.height
        auto viewbox_width = CSSPixels::nearest_value_for(viewbox.width);
        auto viewbox_height = CSSPixels::nearest_value_for(viewbox.height);
        if (viewbox_width != 0 && viewbox_height != 0)
            return viewbox_width / viewbox_height;

        return {};
    }

    // 4. return null
    return {};
}

}

// NB: The exports for the Rust bindings of SVGSVGElement, declared on the Rust side in
//     Libraries/LibWeb/Bindings/Rust/src/svg/svgsvg_element.rs.
namespace Web::SVG {

enum class SVGSVGElementNodeList : u8 {
    Intersection,
    Enclosure,
};

extern "C" {
DOM::NodeList* web_svg_svg_element_node_list(SVGSVGElement*, SVGSVGElementNodeList);
}

DOM::NodeList* web_svg_svg_element_node_list(SVGSVGElement* element, SVGSVGElementNodeList which)
{
    switch (which) {
    case SVGSVGElementNodeList::Intersection:
        return element->get_intersection_list().ptr();
    case SVGSVGElementNodeList::Enclosure:
        return element->get_enclosure_list().ptr();
    }
    VERIFY_NOT_REACHED();
}

}
