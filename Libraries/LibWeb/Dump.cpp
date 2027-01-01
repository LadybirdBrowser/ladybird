/*
 * Copyright (c) 2018-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2021-2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/GenericShorthands.h>
#include <AK/JsonValue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/Dump.h>
#include <LibWeb/Painting/PaintingRustBridge.h>
#include <LibWeb/WebDriver/JSON.h>

namespace Web {

// NB: Implemented in Libraries/LibWeb/Bindings/Rust/src/css/devtools_inspection.rs.
extern "C" void web_css_inspect_element(DOM::Node const&, u32 pseudo_element, u32 asked, bool include_inherited_rules, bool include_user_agent_rules, bool tell_rule_identity, WebDriver::JSONBuilder&);

// NB: Implemented in Libraries/LibWeb/Bindings/Rust/src/css/devtools_requests.rs.
extern "C" FlatPtr web_devtools_answer_request(DOM::Node const& document, FlatPtr request);

// NB: Implemented in Libraries/LibWeb/Bindings/Rust/src/html/storage.rs.
extern "C" void web_html_inspect_storage(DOM::Document const&, bool is_local, WebDriver::JSONBuilder&);

Optional<Utf16String> dump_layout_tree(DOM::Node const& node)
{
    auto dump = Layout::RustFFI::rust_dom_node_dump_layout_tree(&node);
    if (!dump)
        return {};
    return Utf16String::adopt_raw(dump);
}

JsonValue inspect_element(DOM::Element const& element, Optional<CSS::PseudoElement> pseudo_element, WebView::DOMNodeProperties::Type asked, bool include_inherited_rules, bool include_user_agent_rules, bool tell_rule_identity)
{
    return WebDriver::build_json_value([&](WebDriver::JSONBuilder& builder) {
        web_css_inspect_element(element, pseudo_element.has_value() ? to_underlying(*pseudo_element) : NumericLimits<u8>::max(),
            to_underlying(asked), include_inherited_rules, include_user_agent_rules, tell_rule_identity, builder);
    });
}

JsonValue inspect_storage(DOM::Document const& document, StorageAPI::StorageEndpointType storage_endpoint)
{
    VERIFY(first_is_one_of(storage_endpoint, StorageAPI::StorageEndpointType::LocalStorage, StorageAPI::StorageEndpointType::SessionStorage));
    return WebDriver::build_json_value([&](WebDriver::JSONBuilder& builder) {
        web_html_inspect_storage(document, storage_endpoint == StorageAPI::StorageEndpointType::LocalStorage, builder);
    });
}

Utf16String serialize_dom_tree(DOM::Node const& node)
{
    return Utf16String::adopt_raw(DOM::RustFFI::rust_devtools_serialize_dom_tree(&node));
}

bool dom_tree_layout_is_up_to_date(DOM::Node const& node)
{
    return DOM::RustFFI::rust_devtools_dom_tree_layout_is_up_to_date(&node);
}

Utf16String inspect_dom_tree(DOM::Document const& document)
{
    return Utf16String::adopt_raw(DOM::RustFFI::rust_devtools_inspect_dom_tree(&document));
}

String answer_devtools_request(DOM::Document const& document, StringView request)
{
    auto raw_request = Utf16String::from_utf8(request);
    return Utf16String::adopt_raw(web_devtools_answer_request(document, move(raw_request).into_raw())).to_utf8();
}

static JsonValue parse_raw_json(size_t raw)
{
    return MUST(JsonValue::from_string(Utf16String::adopt_raw(raw).to_utf8()));
}

JsonValue inspect_grid_layouts(DOM::Node const& root)
{
    return parse_raw_json(DOM::RustFFI::rust_devtools_inspect_grid_layouts(&root));
}

JsonValue inspect_current_grid(DOM::Node const& node)
{
    return parse_raw_json(DOM::RustFFI::rust_devtools_inspect_current_grid(&node));
}

JsonValue inspect_current_flexbox(DOM::Node const& node, bool only_look_at_parents)
{
    return parse_raw_json(DOM::RustFFI::rust_devtools_inspect_current_flexbox(&node, only_look_at_parents));
}

}
