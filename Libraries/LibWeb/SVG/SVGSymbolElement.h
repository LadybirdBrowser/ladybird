/*
 * Copyright (c) 2023, Preston Taylor <95388976+PrestonLTaylor@users.noreply.github.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/SVG/SVGGraphicsElement.h>

namespace Web::SVG {

class SVGSymbolElement final : public SVGGraphicsElement {
    WEB_WRAPPABLE(SVGSymbolElement, SVGGraphicsElement);

public:
    virtual ~SVGSymbolElement() override = default;

    bool is_direct_child_of_use_shadow_tree() const;

private:
    explicit SVGSymbolElement(DOM::RustMadePrefix);

    virtual CSS::ElementBoxKind box_kind() const override;
};

}
