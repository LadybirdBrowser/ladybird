/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGfx/Forward.h>
#include <LibWeb/SVG/AttributeParsing.h>
#include <LibWeb/SVG/SVGGraphicsElement.h>

namespace Web::SVG {

class SVGMaskElement final : public SVGGraphicsElement {

    WEB_WRAPPABLE(SVGMaskElement, SVGGraphicsElement);

public:
    virtual ~SVGMaskElement() override;

    virtual void attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;

    MaskContentUnits mask_content_units() const;
    MaskUnits mask_units() const;
    NumberPercentage mask_x() const;
    NumberPercentage mask_y() const;
    NumberPercentage mask_width() const;
    NumberPercentage mask_height() const;

private:
    explicit SVGMaskElement(DOM::RustMadePrefix);

    Optional<MaskContentUnits> m_mask_content_units = {};
    Optional<MaskUnits> m_mask_units = {};
    Optional<NumberPercentage> m_x = {};
    Optional<NumberPercentage> m_y = {};
    Optional<NumberPercentage> m_width = {};
    Optional<NumberPercentage> m_height = {};
};

}
