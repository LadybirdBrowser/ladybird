/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/Layout/LayoutRustFFI.h>

namespace Web::Painting {

// Adds a filter's primitives to those used so far by the filters applied together, unless that makes more than they
// may have between them, and so fails to apply.
bool svg_filter_fits_primitive_budget(SVG::SVGFilterElement const&, size_t& primitives_used);
Layout::RustFFI::FfiSvgPaintResourceResolution push_svg_filter_reference(Layout::BegunRead const&, DOM::Document&, Compositing::RustFFI::NodeSlotId, void const* url_value, void* sink);
Layout::RustFFI::FfiSvgPaintResourceResolution push_svg_paint_server_description(Layout::BegunRead const&, DOM::Document&, Compositing::RustFFI::NodeSlotId, bool is_stroke, void* sink);

}
