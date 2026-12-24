/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2024, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/Variant.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/WebDriver/Contexts.h>
#include <LibWeb/WebDriver/JSON.h>

namespace Web::WebDriver {

// NB: The parts of a JSON value in preorder, as the Rust bindings append them in Bindings/Rust/src/webdriver/json.rs:
//     a value, the start of an array or of an object, the end of one, or the name of the property whose value follows.
enum class JSONPart : u8 {
    Null,
    Boolean,
    Number,
    String,
    BeginArray,
    BeginObject,
    End,
    Key,
    Index,
    // NB: A number that is an integer.
    Integer,
};

class JSONBuilder {
public:
    void append(JSONPart part, bool boolean, double number, u32 length, ReadonlyBytes string)
    {
        switch (part) {
        case JSONPart::Null:
            append_value(JsonValue {});
            return;
        case JSONPart::Boolean:
            append_value(JsonValue { boolean });
            return;
        case JSONPart::Number:
            append_value(JsonValue { number });
            return;
        case JSONPart::String:
            append_value(JsonValue { String::from_utf8_without_validation(string) });
            return;
        case JSONPart::BeginArray:
            m_containers.append({ JsonArray { length }, move(m_slot) });
            m_slot = Empty {};
            return;
        case JSONPart::BeginObject:
            m_containers.append({ JsonObject {}, move(m_slot) });
            m_slot = Empty {};
            return;
        case JSONPart::End: {
            auto container = m_containers.take_last();
            m_slot = move(container.slot);
            append_value(move(container.value));
            return;
        }
        case JSONPart::Key:
            m_slot = String::from_utf8_without_validation(string);
            return;
        case JSONPart::Index:
            m_slot = length;
            return;
        case JSONPart::Integer:
            append_value(JsonValue { static_cast<i64>(number) });
            return;
        }
        VERIFY_NOT_REACHED();
    }

    void append_value(JsonValue value)
    {
        if (m_containers.is_empty()) {
            m_result = move(value);
            return;
        }
        auto& container = m_containers.last().value;
        auto slot = exchange(m_slot, Empty {});
        if (container.is_array())
            container.as_array().set(slot.get<u32>(), move(value));
        else
            container.as_object().set(slot.get<String>(), move(value));
    }

    JsonValue take_result()
    {
        VERIFY(m_containers.is_empty());
        return m_result.release_value();
    }

private:
    using Slot = Variant<Empty, String, u32>;

    struct Container {
        JsonValue value;
        Slot slot;
    };

    Vector<Container> m_containers;
    Slot m_slot;
    Optional<JsonValue> m_result;
};

// NB: A JSON value in preorder, as Bindings/Rust/src/webdriver/json.rs takes it. An array or an object is followed by
//     its items, each of which is the value of a property of an object with the key.
struct JSONNode {
    enum class Kind : u8 {
        Null,
        Boolean,
        Number,
        String,
        Array,
        Object,
        // NB: A number that is an integer, which the number holds as well.
        Integer,
    };

    Kind kind;
    bool boolean;
    // The size of an array or an object.
    u32 length;
    double number;
    ReadonlyBytes key;
    ReadonlyBytes string;
};

static void append_json_nodes(Vector<JSONNode>& nodes, JsonValue const& value, ReadonlyBytes key)
{
    if (value.is_object()) {
        auto const& object = value.as_object();
        nodes.append({ .kind = JSONNode::Kind::Object, .boolean = false, .length = static_cast<u32>(object.size()), .number = 0, .key = key, .string = {} });
        object.for_each_member([&](auto const& member_key, auto const& member_value) {
            append_json_nodes(nodes, member_value, member_key.bytes());
        });
        return;
    }
    if (value.is_array()) {
        auto const& array = value.as_array();
        nodes.append({ .kind = JSONNode::Kind::Array, .boolean = false, .length = static_cast<u32>(array.size()), .number = 0, .key = key, .string = {} });
        array.for_each([&](auto const& item) {
            append_json_nodes(nodes, item, {});
        });
        return;
    }
    if (value.is_null()) {
        nodes.append({ .kind = JSONNode::Kind::Null, .boolean = false, .length = 0, .number = 0, .key = key, .string = {} });
        return;
    }
    if (auto number = value.get_double_with_precision_loss(); number.has_value()) {
        auto kind = value.as_number().has<double>() ? JSONNode::Kind::Number : JSONNode::Kind::Integer;
        nodes.append({ .kind = kind, .boolean = false, .length = 0, .number = *number, .key = key, .string = {} });
        return;
    }
    if (value.is_string()) {
        nodes.append({ .kind = JSONNode::Kind::String, .boolean = false, .length = 0, .number = 0, .key = key, .string = value.as_string().bytes() });
        return;
    }
    if (value.is_bool()) {
        nodes.append({ .kind = JSONNode::Kind::Boolean, .boolean = value.as_bool(), .length = 0, .number = 0, .key = key, .string = {} });
        return;
    }
    VERIFY_NOT_REACHED();
}

void lend_json_nodes(JsonValue const& value, void* context, JSONNodeSteps steps)
{
    Vector<JSONNode> nodes;
    append_json_nodes(nodes, value, {});
    steps(context, nodes.span());
}

void lend_json_nodes(JsonValue const& value, Function<void(ReadonlySpan<JSONNode>)> const& callback)
{
    Vector<JSONNode> nodes;
    append_json_nodes(nodes, value, {});
    callback(nodes.span());
}

// NB: The codes of the errors that the Rust bindings report, in the order of ErrorCode in json.rs.
static constexpr Array rust_error_codes {
    ErrorCode::JavascriptError,
    ErrorCode::InvalidArgument,
    ErrorCode::NoSuchHandle,
    ErrorCode::NoSuchFrame,
    ErrorCode::UnknownError,
    ErrorCode::UnsupportedOperation,
    ErrorCode::InvalidSelector,
    ErrorCode::NoSuchElement,
    ErrorCode::NoSuchNode,
    ErrorCode::NoSuchShadowRoot,
    ErrorCode::StaleElementReference,
    ErrorCode::DetachedShadowRoot,
    ErrorCode::NoSuchWindow,
    ErrorCode::ElementNotInteractable,
    ErrorCode::MoveTargetOutOfBounds,
};

extern "C" {

// Defined in Bindings/Rust/src/webdriver/json.rs.
GC::Cell* web_webdriver_json_deserialize_script_arguments(Optional<Error>&, HTML::BrowsingContext const&, HTML::EnvironmentSettingsObject&, ReadonlySpan<JSONNode>);
DOM::Event* web_webdriver_json_deserialize_into_custom_event(Optional<Error>&, HTML::BrowsingContext const&, HTML::EnvironmentSettingsObject&, FlatPtr type, ReadonlySpan<JSONNode>);
bool web_webdriver_get_element_property(JSONBuilder&, Optional<Error>&, HTML::BrowsingContext const&, HTML::EnvironmentSettingsObject&, DOM::Node& element, ReadonlyBytes name);

void web_webdriver_json_append(JSONBuilder&, JSONPart, bool boolean, double number, u32 length, ReadonlyBytes string);
void web_webdriver_set_error(Optional<Error>&, u8 code, ReadonlyBytes message);
bool web_webdriver_json_append_window_proxy_reference(JSONBuilder&, Optional<Error>&, HTML::WindowProxy&);
HTML::WindowProxy* web_webdriver_deserialize_web_frame_or_window(Optional<Error>&, ReadonlyBytes reference, bool is_window);
}

void web_webdriver_json_append(JSONBuilder& builder, JSONPart part, bool boolean, double number, u32 length, ReadonlyBytes string)
{
    builder.append(part, boolean, number, length, string);
}

void web_webdriver_set_error(Optional<Error>& error, u8 code, ReadonlyBytes message)
{
    error = Error::from_code(rust_error_codes[code], StringView { message });
}

// NB: Part of internal JSON clone, matching on a WindowProxy object.
bool web_webdriver_json_append_window_proxy_reference(JSONBuilder& builder, Optional<Error>& error, HTML::WindowProxy& window_proxy)
{
    // If the associated browsing context of the WindowProxy object in value has been destroyed, return error with
    // error code stale element reference.
    auto browsing_context = window_proxy.associated_browsing_context();
    if (!browsing_context || browsing_context->has_navigable_been_destroyed()) {
        error = Error::from_code(ErrorCode::StaleElementReference, "Browsing context has been discarded"sv);
        return false;
    }

    // Otherwise:
    // 1. Let reference be the WindowProxy reference object for value.
    // 2. Return success with data reference.
    builder.append_value(window_proxy_reference_object(window_proxy));
    return true;
}

HTML::WindowProxy* web_webdriver_deserialize_web_frame_or_window(Optional<Error>& error, ReadonlyBytes reference, bool is_window)
{
    auto window_proxy = is_window ? deserialize_web_window(StringView { reference }) : deserialize_web_frame(StringView { reference });
    if (window_proxy.is_error()) {
        error = window_proxy.release_error();
        return nullptr;
    }
    return window_proxy.release_value().ptr();
}

JsonValue build_json_value(Function<void(JSONBuilder&)> const& callback)
{
    JSONBuilder builder;
    callback(builder);
    return builder.take_result();
}

Response json_clone(void* context, JSONCloneSteps steps)
{
    JSONBuilder builder;
    Optional<Error> error;
    if (!steps(context, builder, error))
        return error.release_value();
    return builder.take_result();
}

ErrorOr<GC::Ref<GC::Cell>, Error> json_deserialize_script_arguments(HTML::BrowsingContext const& browsing_context, JsonArray const& arguments)
{
    // NB: The nodes borrow the strings of the arguments, so the arguments are not copied into a JsonValue.
    Vector<JSONNode> nodes;
    nodes.append({ .kind = JSONNode::Kind::Array, .boolean = false, .length = static_cast<u32>(arguments.size()), .number = 0, .key = {}, .string = {} });
    arguments.for_each([&](auto const& argument) {
        append_json_nodes(nodes, argument, {});
    });

    Optional<Error> error;
    auto* cell = web_webdriver_json_deserialize_script_arguments(error, browsing_context, browsing_context.active_document()->relevant_settings_object(), nodes);
    if (!cell)
        return error.release_value();
    return *cell;
}

ErrorOr<GC::Ref<DOM::Event>, Error> json_deserialize_into_custom_event(HTML::BrowsingContext const& browsing_context, Utf16FlyString const& type, JsonValue const& detail)
{
    Vector<JSONNode> nodes;
    append_json_nodes(nodes, detail, {});

    Optional<Error> error;
    auto* event = web_webdriver_json_deserialize_into_custom_event(error, browsing_context, browsing_context.active_document()->relevant_settings_object(), type.raw_identity(), nodes);
    if (!event)
        return error.release_value();
    return *event;
}

Response get_element_property(HTML::BrowsingContext const& browsing_context, DOM::Element& element, String const& name)
{
    JSONBuilder builder;
    Optional<Error> error;
    if (!web_webdriver_get_element_property(builder, error, browsing_context, browsing_context.active_document()->relevant_settings_object(), element, name.bytes()))
        return error.release_value();
    return builder.take_result();
}

}
