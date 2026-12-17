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

void take_built_scroll_container(Layout::BegunRead const& read, DOM::Document& document, Compositing::RustFFI::NodeSlotId slot, bool is_scroll_snap_container)
{
    auto const* scroll_container = document.layout_node_arena().node_if_live(read, slot);
    if (!scroll_container)
        return;
    if (is_scroll_snap_container) {
        document.set_may_have_scroll_snap_areas();
        return;
    }
    // A box that does not snap is snapped to no snap areas, so that a scroll it is given while it does not snap is not
    // undone by a re-snap once it snaps again.
    DOM::RustFFI::rust_css_forget_snapped_areas(&document, scroll_container->document_host(), &scroll_container->held_read(), slot);
}

}
