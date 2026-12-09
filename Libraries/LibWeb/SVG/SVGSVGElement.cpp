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
#include <LibWeb/SVG/SMILTimeContainer.h>
#include <LibWeb/SVG/SVGSVGElement.h>
#include <LibWeb/SVG/SVGViewElement.h>
#include <LibWeb/Selection/Selection.h>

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
    visitor.visit(m_time_container);
}

void SVGSVGElement::inserted()
{
    Base::inserted();
    create_time_container_if_outermost();
}

void SVGSVGElement::adopted_from(DOM::Document& old_document)
{
    Base::adopted_from(old_document);

    // A time container follows the document timeline of the document it was created for, so an adopted svg element
    // creates a new one once it is inserted.
    m_time_container = nullptr;
}

void SVGSVGElement::moved_from(IsSubtreeRoot is_subtree_root, GC::Ptr<Node> old_ancestor)
{
    Base::moved_from(is_subtree_root, old_ancestor);
    create_time_container_if_outermost();
}

void SVGSVGElement::create_time_container_if_outermost()
{
    // The outermost svg element of an SVG document fragment defines its timeline, which it keeps when it is removed or
    // moved and inserted again. The animations inside it update after it, as it comes first in tree order.
    if (m_time_container || !is_connected() || owner_svg_element())
        return;
    m_time_container = SMILTimeContainer::create(document());
    document().begin_smil_time_container_once_loaded(*m_time_container);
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

float SVGSVGElement::current_scale() const
{
    dbgln("(STUBBED) SVGSVGElement::current_scale(). Called on: {}", debug_description());
    return 1.0f;
}

void SVGSVGElement::set_current_scale(float)
{
    dbgln("(STUBBED) SVGSVGElement::set_current_scale(). Called on: {}", debug_description());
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

bool SVGSVGElement::check_intersection() const
{
    dbgln("(STUBBED) SVGSVGElement::check_intersection(). Called on: {}", debug_description());
    return false;
}

bool SVGSVGElement::check_enclosure() const
{
    dbgln("(STUBBED) SVGSVGElement::check_enclosure(). Called on: {}", debug_description());
    return false;
}

void SVGSVGElement::deselect_all() const
{
    // This is equivalent to calling document.getSelection().removeAllRanges() on the document that this ‘svg’ element is in.
    if (auto selection = document().get_selection())
        selection->remove_all_ranges();
}

// https://svgwg.org/specs/animations/#__svg__SVGSVGElement__pauseAnimations
void SVGSVGElement::pause_animations()
{
    // When pauseAnimations() is called, the following steps are run:
    // 1. If the current ‘svg’ element is not the outermost svg element, then return.
    if (owner_svg_element())
        return;

    // 2. Pause the timeline that controls SVG animations for the SVG document fragment that the ‘svg’ element is in.
    // NB: An svg element that has never been connected has no timeline.
    if (m_time_container)
        m_time_container->pause();
}

// https://svgwg.org/specs/animations/#__svg__SVGSVGElement__unpauseAnimations
void SVGSVGElement::unpause_animations()
{
    // When unpauseAnimations() is called, the following steps are run:
    // 1. If the current ‘svg’ element is not the outermost svg element, then return.
    if (owner_svg_element())
        return;

    // 2. Unpause the timeline that controls SVG animations for the SVG document fragment that the ‘svg’ element is in.
    if (m_time_container)
        m_time_container->unpause();
}

// https://svgwg.org/specs/animations/#__svg__SVGSVGElement__animationsPaused
bool SVGSVGElement::animations_paused()
{
    // When animationsPaused() is called, true is returned if the timeline that controls SVG animations for the SVG
    // document fragment that the ‘svg’ element in has been paused by pauseAnimations; otherwise, false is returned.
    auto time_container = outermost_svg_element()->time_container();
    return time_container && time_container->is_paused();
}

// https://svgwg.org/specs/animations/#__svg__SVGSVGElement__getCurrentTime
float SVGSVGElement::get_current_time()
{
    // When getCurrentTime() is called, the following steps are run:
    // 1. If the timeline for the current SVG document fragment has not yet begun, then return 0.
    auto time_container = outermost_svg_element()->time_container();
    if (!time_container || !time_container->has_begun())
        return 0;

    // 2. Otherwise, the timeline for the current SVG document fragment has begun. Return the current time in seconds
    //    relative to the start time of the timeline.
    return static_cast<float>(time_container->current_time_in_milliseconds() / 1000.);
}

// https://svgwg.org/specs/animations/#__svg__SVGSVGElement__setCurrentTime
void SVGSVGElement::set_current_time(float seconds)
{
    // When setCurrentTime(seconds) is called, the following steps are run:
    // 1. If the current ‘svg’ element is not the outermost svg element, then return.
    if (owner_svg_element() || !m_time_container)
        return;

    // 2. If the timeline for the current SVG document fragment has begun, then the timeline's current time (in seconds,
    //    relative to the start time of the timeline) is set to seconds.
    auto milliseconds = static_cast<double>(seconds) * 1000.;
    if (m_time_container->has_begun()) {
        m_time_container->seek_to_time_in_milliseconds(milliseconds);
        return;
    }

    // 3. Otherwise, the timeline has not begun. seconds is recorded on the current SVG document fragment as the time to
    //    be seeked to once the timeline has begun. If multiple calls to setCurrentTime are made before the timeline has
    //    begun, the most recent call's time will be used to seek the timeline once it begins.
    m_time_container->record_time_to_seek_to_once_begun_in_milliseconds(milliseconds);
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

enum class SVGSVGElementBoolean : u8 {
    CheckIntersection,
    CheckEnclosure,
    AnimationsPaused,
};

enum class SVGSVGElementNumber : u8 {
    CurrentScale,
    CurrentTime,
};

enum class SVGSVGElementSteps : u8 {
    SetCurrentScale,
    DeselectAll,
    PauseAnimations,
    UnpauseAnimations,
    SetCurrentTime,
};

extern "C" {
DOM::NodeList* web_svg_svg_element_node_list(SVGSVGElement*, SVGSVGElementNodeList);
bool web_svg_svg_element_boolean(SVGSVGElement*, SVGSVGElementBoolean);
float web_svg_svg_element_number(SVGSVGElement*, SVGSVGElementNumber);
void web_svg_svg_element_steps(SVGSVGElement*, SVGSVGElementSteps, float value);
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

bool web_svg_svg_element_boolean(SVGSVGElement* element, SVGSVGElementBoolean which)
{
    switch (which) {
    case SVGSVGElementBoolean::CheckIntersection:
        return element->check_intersection();
    case SVGSVGElementBoolean::CheckEnclosure:
        return element->check_enclosure();
    case SVGSVGElementBoolean::AnimationsPaused:
        return element->animations_paused();
    }
    VERIFY_NOT_REACHED();
}

float web_svg_svg_element_number(SVGSVGElement* element, SVGSVGElementNumber which)
{
    switch (which) {
    case SVGSVGElementNumber::CurrentScale:
        return element->current_scale();
    case SVGSVGElementNumber::CurrentTime:
        return element->get_current_time();
    }
    VERIFY_NOT_REACHED();
}

void web_svg_svg_element_steps(SVGSVGElement* element, SVGSVGElementSteps which, float value)
{
    switch (which) {
    case SVGSVGElementSteps::SetCurrentScale:
        element->set_current_scale(value);
        return;
    case SVGSVGElementSteps::DeselectAll:
        element->deselect_all();
        return;
    case SVGSVGElementSteps::PauseAnimations:
        element->pause_animations();
        return;
    case SVGSVGElementSteps::UnpauseAnimations:
        element->unpause_animations();
        return;
    case SVGSVGElementSteps::SetCurrentTime:
        element->set_current_time(value);
        return;
    }
    VERIFY_NOT_REACHED();
}

}
