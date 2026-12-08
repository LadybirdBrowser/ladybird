/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/DOM/CharacterData.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/HTMLCollection.h>
#include <LibWeb/DOM/NodeList.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/WebDriver/JSON.h>
#include <LibWebCommon/WebView/Debugger.h>

namespace Web::HTML {

// How many items, entries, or properties a preview lists, which is all a console shows of an object before it's expanded.
static constexpr size_t PREVIEW_ITEM_COUNT = 10;

static String preview_text(Utf16View text)
{
    constexpr size_t limit = 1024;
    auto prefix = text.substring_view(0, min(text.length_in_code_units(), limit)).to_utf8_but_should_be_ported_to_utf16();
    if (text.length_in_code_units() > limit)
        return MUST(String::formatted("{}...", prefix));
    return prefix;
}

// NB: Called by the Rust bindings, in Bindings/Rust/src/html/devtools_object_table.rs.
extern "C" {
void web_devtools_set_value(WebView::DebuggerValue&, WebView::DebuggerValueType, bool boolean_value, double number_value, bool has_text, FlatPtr text, u64 object_id, ReadonlyBytes object_class, void* context, WebDriver::JSONCloneSteps grip_fields);
WebView::DebuggerValue* web_devtools_set_prototype(WebView::DebuggerObjectProperties&);
WebView::DebuggerProperty* web_devtools_append_property(WebView::DebuggerObjectProperties&, FlatPtr name, bool writable, bool enumerable, bool configurable);
WebView::DebuggerValue* web_devtools_set_property_value(WebView::DebuggerProperty&, u8 which);
bool web_devtools_is_node_list_or_html_collection(Bindings::Wrappable const&);
void web_devtools_node_grip_fields(DOM::Node&, void* context, WebDriver::JSONNodeSteps);
}

void web_devtools_set_value(WebView::DebuggerValue& result, WebView::DebuggerValueType type, bool boolean_value, double number_value, bool has_text, FlatPtr text, u64 object_id, ReadonlyBytes object_class, void* context, WebDriver::JSONCloneSteps grip_fields)
{
    result.type = type;
    result.boolean_value = boolean_value;
    result.number_value = number_value;
    if (has_text)
        result.text = Utf16String::from_raw(text);
    result.object_id = object_id;
    result.object_class = String::from_utf8_without_validation(object_class);
    if (grip_fields)
        result.grip_fields = WebDriver::json_clone(context, grip_fields).release_value();
}

WebView::DebuggerValue* web_devtools_set_prototype(WebView::DebuggerObjectProperties& result)
{
    result.prototype.emplace();
    return &result.prototype.value();
}

WebView::DebuggerProperty* web_devtools_append_property(WebView::DebuggerObjectProperties& result, FlatPtr name, bool writable, bool enumerable, bool configurable)
{
    result.properties.append({
        .name = Utf16String::from_raw(name),
        .value = {},
        .getter = {},
        .setter = {},
        .writable = writable,
        .enumerable = enumerable,
        .configurable = configurable,
    });
    return &result.properties.last();
}

WebView::DebuggerValue* web_devtools_set_property_value(WebView::DebuggerProperty& property, u8 which)
{
    switch (which) {
    case 0:
        property.value.emplace();
        return &property.value.value();
    case 1:
        property.getter.emplace();
        return &property.getter.value();
    case 2:
        property.setter.emplace();
        return &property.setter.value();
    }
    VERIFY_NOT_REACHED();
}

bool web_devtools_is_node_list_or_html_collection(Bindings::Wrappable const& wrappable)
{
    return is<DOM::NodeList>(wrappable) || is<DOM::HTMLCollection>(wrappable);
}

// NB: The grip fields of a node, which the Rust bindings give the grip of a node.
void web_devtools_node_grip_fields(DOM::Node& node, void* context, WebDriver::JSONNodeSteps steps)
{
    JsonObject fields;
    JsonObject preview;
    preview.set("kind"sv, "DOMNode"sv);
    preview.set("nodeType"sv, node.node_type());
    preview.set("isConnected"sv, node.is_connected());

    auto node_name = preview_text(node.node_name().view());
    if (auto const* element = as_if<DOM::Element>(node)) {
        // The nodeName of an HTML element is its tag name in uppercase, but a console writes the tag the way the
        // markup does.
        if (element->namespace_uri() == Namespace::HTML)
            node_name = node_name.to_ascii_lowercase();

        JsonObject attributes;
        for (auto const& attribute : element->attribute_list().slice(0, min(element->attribute_list_size(), PREVIEW_ITEM_COUNT))) {
            attributes.set(preview_text(attribute.name.as_string().view()), preview_text(attribute.value));
        }
        preview.set("attributes"sv, move(attributes));
        preview.set("attributesLength"sv, element->attribute_list_size());
    } else if (auto const* character_data = as_if<DOM::CharacterData>(node)) {
        preview.set("textContent"sv, preview_text(character_data->data()));
    } else if (auto const* document = as_if<DOM::Document>(node)) {
        preview.set("location"sv, document->url().serialize());
    }
    preview.set("nodeName"sv, move(node_name));

    // The DevTools server completes this with the browsing context, so a client can select the node in its
    // inspector.
    JsonObject content_dom_reference;
    content_dom_reference.set("id"sv, node.unique_id().value());
    fields.set("contentDomReference"sv, move(content_dom_reference));
    fields.set("preview"sv, move(preview));
    WebDriver::lend_json_nodes(fields, context, steps);
}

}
