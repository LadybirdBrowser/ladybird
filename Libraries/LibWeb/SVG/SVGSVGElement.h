/*
 * Copyright (c) 2020, Matthew Olsson <matthewcolsson@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/CSS/Length.h>
#include <LibWeb/CSS/Sizing.h>
#include <LibWeb/Geometry/DOMPoint.h>
#include <LibWeb/Geometry/DOMPointReadOnly.h>
#include <LibWeb/Geometry/DOMRect.h>
#include <LibWeb/Geometry/DOMRectReadOnly.h>
#include <LibWeb/Layout/LayoutRustFFI.h>
#include <LibWeb/SVG/SVGGraphicsElement.h>
#include <LibWeb/SVG/SVGLength.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::SVG {

class SVGSVGElement final : public SVGGraphicsElement {
    WEB_WRAPPABLE(SVGSVGElement, SVGGraphicsElement);

public:
    // The view box that the viewBox attribute gives, if it is present and valid.
    Optional<Layout::RustFFI::FfiSvgViewBox> view_box() const;
    Optional<Layout::RustFFI::FfiSvgViewBox> active_view_box() const;

    void set_active_view(GC::Ptr<SVGViewElement>, Optional<Layout::RustFFI::FfiSvgViewBox> view_specification_view_box);

    // AD-HOC: The spec states that the x, y, width and height IDL attributes reflect the respective computed values and their
    //         corresponding presentation attributes but other browsers reflect the attribute values instead - see
    //         https://github.com/w3c/svgwg/issues/1153

    float current_scale() const;
    void set_current_scale(float);

    GC::Ref<Geometry::DOMPointReadOnly> current_translate() const;

    GC::Ref<DOM::NodeList> get_intersection_list() const;
    GC::Ref<DOM::NodeList> get_enclosure_list() const;
    bool check_intersection() const;
    bool check_enclosure() const;

    void deselect_all() const;

    void pause_animations();
    void unpause_animations();
    bool animations_paused();
    float get_current_time();
    void set_current_time(float seconds);

    GC::Ptr<SMILTimeContainer> time_container() const { return m_time_container; }

    // The width/height attributes parsed as the CSS width/height properties, when that yields a
    // plain <length> - the only case the natural size negotiation can use.
    [[nodiscard]] Optional<CSS::Length> width_attribute_length() const;
    [[nodiscard]] Optional<CSS::Length> height_attribute_length() const;

    // The natural aspect ratio the active SVG view or the viewBox gives an <svg>, which its natural size negotiation
    // falls back to where its width and height do not both give it one.
    static Optional<CSSPixelFraction> view_box_natural_aspect_ratio(SVGSVGElement const&);

private:
    explicit SVGSVGElement(DOM::RustMadePrefix);

    virtual void visit_edges(Visitor&) override;
    virtual void inserted() override;
    virtual void adopted_from(DOM::Document&) override;
    virtual void moved_from(IsSubtreeRoot, GC::Ptr<Node> old_ancestor) override;

    // The view box of the active SVG view, given by a view element or a view specification.
    Optional<Layout::RustFFI::FfiSvgViewBox> active_view_box_of_svg_view() const;

    virtual void attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;
    virtual void children_changed(ChildrenChangedMetadata const&) override;

    void update_fallback_view_box_for_svg_as_image();
    void create_time_container_if_outermost();

    Optional<Layout::RustFFI::FfiSvgViewBox> m_fallback_view_box_for_svg_as_image;

    mutable Optional<Optional<CSS::Length>> m_cached_width_attribute_length;
    mutable Optional<Optional<CSS::Length>> m_cached_height_attribute_length;

    mutable GC::Ptr<Geometry::DOMPointReadOnly> m_current_translate;

    GC::Ptr<SVGViewElement> m_active_view_element;
    Optional<Layout::RustFFI::FfiSvgViewBox> m_view_specification_view_box;

    GC::Ptr<SMILTimeContainer> m_time_container;
};

}
