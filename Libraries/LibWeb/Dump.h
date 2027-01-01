/*
 * Copyright (c) 2018-2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/StorageAPI/StorageEndpoint.h>
#include <LibWebCommon/WebView/DOMNodeProperties.h>

namespace Web {

// The layout tree of the node as it is, or none where it has no layout node.
WEB_API Optional<Utf16String> dump_layout_tree(DOM::Node const&);

// What DevTools asks about the element or its pseudo-element, whose style and layout this brings up to date: null for
// one without what is asked.
WEB_API JsonValue inspect_element(DOM::Element const&, Optional<CSS::PseudoElement>, WebView::DOMNodeProperties::Type, bool include_inherited_rules, bool include_user_agent_rules, bool tell_rule_identity = false);

// The answer to a request of DevTools about the page with this top-level document, both JSON objects, see
// Libraries/LibWeb/Bindings/Rust/src/css/devtools_requests.rs.
WEB_API String answer_devtools_request(DOM::Document const&, StringView request);

// The items of the local or session storage of the document, for DevTools: none where its script cannot get at it.
WEB_API JsonValue inspect_storage(DOM::Document const&, StorageAPI::StorageEndpointType);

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
