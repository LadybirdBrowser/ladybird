/*
 * Copyright (c) 2018-2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <AK/StringBuilder.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/WebView/DOMNodeProperties.h>

namespace Web {

WEB_API void dump_tree(HTML::LocalNavigable&);
void dump_tree(StringBuilder&, DOM::Node const&);
WEB_API void dump_tree(DOM::Node const&);
// The layout tree of the node as it is, or none where it has no layout node. An interactive dump is in color.
WEB_API Optional<Utf16String> dump_layout_tree(DOM::Node const&, bool interactive = false);
WEB_API void dump_style_sheets(DOM::Document const&);
WEB_API void dump_css_errors();
WEB_API void dump_computed_styles(DOM::Document const&);

// What DevTools asks about the element or its pseudo-element, whose style and layout this brings up to date: null for
// one without what is asked.
WEB_API JsonValue inspect_element(DOM::Element const&, Optional<CSS::PseudoElement>, WebView::DOMNodeProperties::Type, bool include_inherited_rules, bool include_user_agent_rules);

// The node and everything below it as JSON, for DevTools.
WEB_API Utf16String serialize_dom_tree(DOM::Node const&);
// Whether the layout that serialize_dom_tree() reads is up to date, where a rendering update brings it up to date.
WEB_API bool dom_tree_layout_is_up_to_date(DOM::Node const&);
// The document as serialize_dom_tree() has it, with the layout that reads brought up to date.
WEB_API Utf16String inspect_dom_tree(DOM::Document const&);

// The grid and flex containers that the layout inspector of DevTools asks for, with layout brought up to date.
WEB_API JsonValue inspect_grid_layouts(DOM::Node const& root);
WEB_API JsonValue inspect_current_grid(DOM::Node const&);
WEB_API JsonValue inspect_current_flexbox(DOM::Node const&, bool only_look_at_parents);

}
