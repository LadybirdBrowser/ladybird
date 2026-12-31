/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Time.h>
#include <LibGC/Ptr.h>
#include <LibGfx/AffineTransform.h>
#include <LibGfx/Forward.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/Painting/PaintableTypes.h>

namespace Web::Painting {

WEB_API void set_paint_viewport_scrollbars(bool enabled);
bool should_paint_viewport_scrollbars();

Compositing::RustFFI::NodeSlotId committed_row_slot(Layout::Node const&);
Compositing::RustFFI::NodeSlotId viewport_row_slot(Layout::BegunRead const&, DOM::Document const&);

WEB_API bool has_committed_box(Layout::Node const&);
WEB_API Layout::Node* layout_node_for_committed_slot(Layout::BegunRead const&, Layout::NodeArena&, Compositing::RustFFI::NodeSlotId);

WEB_API CSSPixelRect absolute_border_box_rect(Layout::Node const&);
WEB_API Optional<CSSPixelRect> scrollable_overflow_rect(Layout::Node const&);

WEB_API bool is_navigable_container_viewport_paintable(Layout::Node const&);

// What maps the CSS-pixel geometry of the document's boxes to and from its viewport: the document's visual context tree,
// brought up to date, under its scroll offsets, as the host has them where the mapping is used. A document without a
// committed viewport box maps nothing.
WEB_API Layout::RustFFI::FfiViewportMapping viewport_mapping(DOM::Document const&);

WEB_API Optional<String> grid_layout_json(Layout::Node const&, UniqueNodeID);
WEB_API Optional<String> flex_layout_json(Layout::Node const&, UniqueNodeID);

// The node a layout row stands for, as the arena names it.
WEB_API DOM::NodeIdentity node_identity_of(Layout::RustFFI::FfiNodeIdentity);

WEB_API CSSPixelRect bounding_client_rect(Layout::Node const&, Layout::RustFFI::FfiViewportMapping const&);

}
