/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/ColorResolutionStyle.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/Layout/Node.h>

namespace Web::CSS {

ColorResolutionStyle ColorResolutionStyle::for_layout_node(Layout::NodeWithStyle const& layout_node)
{
    return {
        .inherited_ui_values = &layout_node.style_group<ComputedValues::InheritedUIValues>(),
        .inherited_text_values = &layout_node.style_group<ComputedValues::InheritedTextValues>(),
    };
}

}
