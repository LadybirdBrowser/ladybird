/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/String.h>
#include <AK/Utf16String.h>
#include <LibJS/Runtime/AbstractOperations.h>
#include <LibJS/Runtime/Completion.h>
#include <LibJS/Runtime/Value.h>
#include <LibWeb/Infra/JSON.h>
#include <LibWeb/WebIDL/ExceptionOr.h>

namespace Web::Infra {

// https://infra.spec.whatwg.org/#serialize-a-javascript-value-to-a-json-string
WebIDL::ExceptionOr<String> serialize_javascript_value_to_json_string(JS::Realm& realm, JS::Value value)
{
    auto& vm = realm.vm();

    // 1. Let result be ? Call(%JSON.stringify%, undefined, « value »).
    auto result = TRY(JS::call(vm, *realm.intrinsics().json_stringify_function(), JS::js_undefined(), value));

    // 2. If result is undefined, then throw a TypeError.
    if (result.is_undefined())
        return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "Result of stringifying value must not be undefined"_utf16 };

    // 3. Assert: result is a string.
    VERIFY(result.is_string());

    // 4. Return result.
    return result.as_string().utf16_string_view().to_utf8_but_should_be_ported_to_utf16();
}

// NB: An Infra value of a JSON-compatible tree in preorder, as Libraries/LibWeb/Bindings/Rust/src/infra/json.rs takes
//     it. A list or a map is followed by its items, each of which is the value of a map entry with the key.
struct InfraJSONNode {
    enum class Kind : u8 {
        Null,
        Boolean,
        Number,
        String,
        List,
        Map,
    };

    Kind kind;
    bool boolean;
    // The number, or the size of a list or a map.
    u32 number;
    ReadonlyBytes key;
    ReadonlyBytes string;
};

// NB: The Rust bindings serialize the value, in Libraries/LibWeb/Bindings/Rust/src/infra/json.rs.
extern "C" void web_infra_serialize_an_infra_value_to_json_bytes(JS::VM&, JS::Realm&, ReadonlySpan<InfraJSONNode>, ByteBuffer* bytes, void (*copy)(ByteBuffer*, ReadonlyBytes));

static void append_base_value_nodes(Vector<InfraJSONNode>& nodes, JSONBaseValue const& value, ReadonlyBytes key)
{
    value.visit(
        [&](Empty) { nodes.append({ .kind = InfraJSONNode::Kind::Null, .boolean = false, .number = 0, .key = key, .string = {} }); },
        [&](bool boolean) { nodes.append({ .kind = InfraJSONNode::Kind::Boolean, .boolean = boolean, .number = 0, .key = key, .string = {} }); },
        [&](u16 number) { nodes.append({ .kind = InfraJSONNode::Kind::Number, .boolean = false, .number = number, .key = key, .string = {} }); },
        [&](u32 number) { nodes.append({ .kind = InfraJSONNode::Kind::Number, .boolean = false, .number = number, .key = key, .string = {} }); },
        [&](String const& string) { nodes.append({ .kind = InfraJSONNode::Kind::String, .boolean = false, .number = 0, .key = key, .string = string.bytes() }); });
}

static void append_value_nodes(Vector<InfraJSONNode>& nodes, JSONValue const& value, ReadonlyBytes key)
{
    value.visit(
        [&](JSONBaseValue const& base_value) { append_base_value_nodes(nodes, base_value, key); },
        [&](Vector<JSONBaseValue> const& list) {
            nodes.append({ .kind = InfraJSONNode::Kind::List, .boolean = false, .number = static_cast<u32>(list.size()), .key = key, .string = {} });
            for (auto const& item : list)
                append_base_value_nodes(nodes, item, {});
        });
}

static void append_object_nodes(Vector<InfraJSONNode>& nodes, JSONObject const& object, ReadonlyBytes key)
{
    nodes.append({ .kind = InfraJSONNode::Kind::Map, .boolean = false, .number = static_cast<u32>(object.value.size()), .key = key, .string = {} });
    for (auto const& entry : object.value) {
        entry.value.visit(
            [&](JSONValue const& value) { append_value_nodes(nodes, value, entry.key.bytes()); },
            [&](JSONObject const& value) { append_object_nodes(nodes, value, entry.key.bytes()); });
    }
}

// https://infra.spec.whatwg.org/#serialize-a-javascript-value-to-json-bytes
ByteBuffer serialize_an_infra_value_to_json_bytes(JS::Realm& realm, JSONTopLevel const& value)
{
    Vector<InfraJSONNode> nodes;
    value.visit(
        [&](JSONValue const& json_value) { append_value_nodes(nodes, json_value, {}); },
        [&](JSONObject const& object) { append_object_nodes(nodes, object, {}); });

    ByteBuffer bytes;
    web_infra_serialize_an_infra_value_to_json_bytes(realm.vm(), realm, nodes, &bytes, [](ByteBuffer* bytes, ReadonlyBytes serialized) {
        *bytes = MUST(ByteBuffer::copy(serialized));
    });
    return bytes;
}

}
