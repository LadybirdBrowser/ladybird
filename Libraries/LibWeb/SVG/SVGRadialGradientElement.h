/*
 * Copyright (c) 2023, MacDue <macdue@dueutil.tech>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/SVG/SVGGradientElement.h>

namespace Web::SVG {

class SVGRadialGradientElement : public SVGGradientElement {
    WEB_WRAPPABLE(SVGRadialGradientElement, SVGGradientElement);

public:
    virtual ~SVGRadialGradientElement() override = default;

    virtual void attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;

    virtual void push_paint_server_description(void* sink) const override;

protected:
    explicit SVGRadialGradientElement(DOM::RustMadePrefix);

private:
    GC::Ptr<SVGRadialGradientElement const> linked_radial_gradient(GC::RootHashTable<SVGGradientElement const*>& seen_gradients) const
    {
        if (auto gradient = linked_gradient(seen_gradients); gradient && is<SVGRadialGradientElement>(*gradient))
            return &as<SVGRadialGradientElement>(*gradient);
        return {};
    }

    NumberPercentage start_circle_x() const;
    NumberPercentage start_circle_y() const;
    NumberPercentage start_circle_radius() const;
    NumberPercentage end_circle_x() const;
    NumberPercentage end_circle_y() const;
    NumberPercentage end_circle_radius() const;

    NumberPercentage start_circle_x_impl(GC::RootHashTable<SVGGradientElement const*>& seen_gradients) const;
    NumberPercentage start_circle_y_impl(GC::RootHashTable<SVGGradientElement const*>& seen_gradients) const;
    NumberPercentage start_circle_radius_impl(GC::RootHashTable<SVGGradientElement const*>& seen_gradients) const;
    NumberPercentage end_circle_x_impl(GC::RootHashTable<SVGGradientElement const*>& seen_gradients) const;
    NumberPercentage end_circle_y_impl(GC::RootHashTable<SVGGradientElement const*>& seen_gradients) const;
    NumberPercentage end_circle_radius_impl(GC::RootHashTable<SVGGradientElement const*>& seen_gradients) const;

    Optional<NumberPercentage> m_cx;
    Optional<NumberPercentage> m_cy;
    Optional<NumberPercentage> m_fx;
    Optional<NumberPercentage> m_fy;
    Optional<NumberPercentage> m_fr;
    Optional<NumberPercentage> m_r;
};

}
