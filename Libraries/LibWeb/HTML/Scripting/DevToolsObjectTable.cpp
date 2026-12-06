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
#include <LibWeb/HTML/Scripting/DevToolsObjectTable.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/WebDriver/JSON.h>

namespace Web::HTML {

// How many items, entries, or properties a preview lists, which is all a console shows of an object before it's expanded.
static constexpr size_t PREVIEW_ITEM_COUNT = 10;

// NB: Why the Rust bindings could not list the properties of an object.
enum class PropertiesError : u8 {
    None,
    Prototype,
    Properties,
    Property,
};

// NB: The serialization of the Rust bindings, in Bindings/Rust/src/html/devtools_object_table.rs.
extern "C" {
void web_devtools_serialize_value(DevToolsObjectTable&, JSValue, WebView::DebuggerValue&);
void web_devtools_serialize_value_as_grip(DevToolsObjectTable&, JSValue, WebDriver::JSONBuilder&);
void web_devtools_serialize_console_table_arguments(DevToolsObjectTable&, JSValue table_data, WebDriver::JSONBuilder&);
PropertiesError web_devtools_properties_for_object(DevToolsObjectTable&, GC::Cell& object, WebView::DebuggerObjectProperties&);
}

static String preview_text(Utf16View text)
{
    constexpr size_t limit = 1024;
    auto prefix = text.substring_view(0, min(text.length_in_code_units(), limit)).to_utf8_but_should_be_ported_to_utf16();
    if (text.length_in_code_units() > limit)
        return MUST(String::formatted("{}...", prefix));
    return prefix;
}

WebView::DebuggerValue DevToolsObjectTable::serialize_value(JSValue value)
{
    WebView::DebuggerValue result;
    web_devtools_serialize_value(*this, value, result);
    return result;
}

JsonValue DevToolsObjectTable::serialize_value_as_grip(JSValue value)
{
    return WebDriver::build_json_value([&](WebDriver::JSONBuilder& builder) {
        web_devtools_serialize_value_as_grip(*this, value, builder);
    });
}

Vector<JsonValue> DevToolsObjectTable::serialize_console_table_arguments(JSValue table_data)
{
    auto arguments = WebDriver::build_json_value([&](WebDriver::JSONBuilder& builder) {
        web_devtools_serialize_console_table_arguments(*this, table_data, builder);
    });
    Vector<JsonValue> result;
    arguments.as_array().for_each([&](auto const& argument) {
        result.append(argument);
    });
    return result;
}

// Every table in the process takes its IDs from one count, so an ID never names a different object: The table of a
// document's console starts over when the next document replaces it, and DevTools may still hold IDs from the last.
static u64 s_next_object_id = 1;

u64 DevToolsObjectTable::id_for_object(GC::Cell& object)
{
    if (auto existing_id = m_object_ids.get(&object); existing_id.has_value())
        return *existing_id;

    auto object_id = s_next_object_id++;
    m_object_ids.set(&object, object_id);
    m_objects.set(object_id, object);
    if (m_root_objects == RootObjects::Yes)
        m_roots.append(GC::make_root(object));
    return object_id;
}

ErrorOr<WebView::DebuggerObjectProperties> DevToolsObjectTable::properties_for_object(u64 object_id)
{
    auto object_iterator = m_objects.find(object_id);
    if (object_iterator == m_objects.end())
        return Error::from_string_literal("Unable to locate object");
    // serialize_value() may add entries to m_objects, so keep a reference independent of the map's storage.
    auto object = object_iterator->value;

    WebView::DebuggerObjectProperties result;
    switch (web_devtools_properties_for_object(*this, object, result)) {
    case PropertiesError::None:
        return result;
    case PropertiesError::Prototype:
        return Error::from_string_literal("Unable to inspect object prototype");
    case PropertiesError::Properties:
        return Error::from_string_literal("Unable to inspect object properties");
    case PropertiesError::Property:
        return Error::from_string_literal("Unable to inspect object property");
    }
    VERIFY_NOT_REACHED();
}

void DevToolsObjectTable::clear()
{
    m_objects.clear();
    m_object_ids.clear();
    m_roots.clear();
}

void DevToolsObjectTable::visit_edges(GC::Cell::Visitor& visitor)
{
    visitor.visit(m_objects);
    visitor.visit(m_object_ids);
}

// NB: Called by the Rust bindings, in Bindings/Rust/src/html/devtools_object_table.rs.
extern "C" {
u64 web_devtools_id_for_object(DevToolsObjectTable&, GC::Cell& object);
void web_devtools_set_value(WebView::DebuggerValue&, WebView::DebuggerValueType, bool boolean_value, double number_value, bool has_text, FlatPtr text, u64 object_id, ReadonlyBytes object_class, void* context, WebDriver::JSONCloneSteps grip_fields);
WebView::DebuggerValue* web_devtools_set_prototype(WebView::DebuggerObjectProperties&);
WebView::DebuggerProperty* web_devtools_append_property(WebView::DebuggerObjectProperties&, FlatPtr name, bool writable, bool enumerable, bool configurable);
WebView::DebuggerValue* web_devtools_set_property_value(WebView::DebuggerProperty&, u8 which);
bool web_devtools_is_node_list_or_html_collection(Bindings::Wrappable const&);
void web_devtools_node_grip_fields(DOM::Node&, void* context, WebDriver::JSONNodeSteps);
}

u64 web_devtools_id_for_object(DevToolsObjectTable& table, GC::Cell& object)
{
    return table.id_for_object(object);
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
