/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/Enums.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/PaintingRustBridge.h>
#include <LibWeb/Painting/ScrollSnap.h>

namespace Web::Painting {

// https://drafts.csswg.org/css-scroll-snap-1/#scroll-snap-container
bool is_scroll_snap_container(Layout::Node const& node, RegisterScrollSnapContainer register_scroll_snap_container)
{
    auto const* node_with_style = as_if<Layout::NodeWithStyle>(node);
    if (!node_with_style || !node_with_style->is_scroll_container())
        return false;
    // OPTIMIZATION: Only the viewport takes its snap type from another box's style, the document element's, so any
    //               other box without one snaps nothing. Asking the render state what the box snaps measures its
    //               overflow.
    if (!node.is_viewport() && node_with_style->style_group<CSS::ComputedValues::MiscInteractionValues>().scroll_snap_strictness_value() == CSS::ScrollSnapStrictness::None)
        return false;
    return Layout::RustFFI::render_state_is_scroll_snap_container(&node.document(), node.document_host(), Layout::Node::slot_id(&node), register_scroll_snap_container == RegisterScrollSnapContainer::Yes);
}

}
