/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/Random.h>
#include <LibGC/Root.h>
#include <LibWeb/DOM/Attr.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/HTMLCollection.h>
#include <LibWeb/DOM/NamedNodeMap.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/NodeList.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/WebDriver/BiDi/BiDi.h>
#include <LibWeb/WebDriver/BiDi/RemoteValue.h>
#include <LibWeb/WebDriver/ElementReference.h>
#include <LibWeb/WebDriver/JSON.h>

namespace Web::WebDriver::BiDi {

static Error invalid_argument(StringView message)
{
    return Error::from_code(ErrorCode::InvalidArgument, message);
}

static String to_utf8(Utf16View view)
{
    return view.to_utf8_but_should_be_ported_to_utf16();
}

// https://w3c.github.io/webdriver-bidi/#type-script-ResultOwnership
ErrorOr<ResultOwnership, Error> parse_result_ownership(JsonValue const& value)
{
    // script.ResultOwnership = "root" / "none"
    if (value.is_string()) {
        if (value.as_string() == "root"sv)
            return ResultOwnership::Root;
        if (value.as_string() == "none"sv)
            return ResultOwnership::None;
    }
    return invalid_argument("Result ownership must be \"root\" or \"none\""sv);
}

RemoteValueSerializationOptions RemoteValueSerializationOptions::from(SerializationOptions const& options)
{
    return {
        .has_max_dom_depth = options.max_dom_depth.has_value(),
        .max_dom_depth = options.max_dom_depth.value_or(0),
        .has_max_object_depth = options.max_object_depth.has_value(),
        .max_object_depth = options.max_object_depth.value_or(0),
        .include_shadow_tree = options.include_shadow_tree,
    };
}

// https://w3c.github.io/webdriver-bidi/#handle-object-map
// Each ECMAScript Realm has a corresponding handle object map. This is a strong map from handle ids to their
// corresponding objects.
// NB: Keyed by realm id. The map of a window realm is cleared when its document is unloaded.
// NB: A handle names an object or a symbol, which a cell of the Rust bindings holds, and which the map keeps alive.
using HandleObjectMap = HashMap<String, GC::Root<GC::Cell>>;
static HashMap<String, HandleObjectMap>& handle_object_maps()
{
    static auto& maps = *new HashMap<String, HandleObjectMap>;
    return maps;
}

// NB: The id of a realm that is not the realm of a window, which no document names.
static HashMap<HTML::EnvironmentSettingsObject const*, String>& other_realm_ids()
{
    static auto& ids = *new HashMap<HTML::EnvironmentSettingsObject const*, String>;
    return ids;
}

// https://w3c.github.io/webdriver-bidi/#realm-id
// Each realm has an associated realm id, which is a string uniquely identifying that realm. This is implicitly set when
// the realm is created.
// NB: The realm of a window is named by the document that is its window's associated Document, which the browser
//     process routes commands to. A window that a new document reuses is a new realm for WebDriver BiDi.
String realm_id(HTML::EnvironmentSettingsObject& settings)
{
    if (auto* window = Bindings::window_from_global_object(settings.global_object())) {
        auto id = window->associated_document().id();
        return MUST(String::formatted("{}.{}", id.namespace_id, id.local_id));
    }

    return other_realm_ids().ensure(&settings, [] { return generate_random_uuid(); });
}

HTML::EnvironmentSettingsObject* settings_with_realm_id(HTML::Navigable& navigable, StringView id)
{
    auto* local_navigable = as_if<HTML::LocalNavigable>(navigable);
    if (!local_navigable)
        return nullptr;

    auto document = local_navigable->active_document();
    if (!document)
        return nullptr;

    auto& settings = document->relevant_settings_object();
    if (realm_id(settings) != id)
        return nullptr;
    return &settings;
}

void clear_handle_object_map(HTML::EnvironmentSettingsObject& settings)
{
    handle_object_maps().remove(realm_id(settings));
}

void clear_all_handle_object_maps()
{
    handle_object_maps().clear();
    other_realm_ids().clear();
}

bool remove_handle(HTML::EnvironmentSettingsObject& settings, StringView handle_id)
{
    auto map = handle_object_maps().find(realm_id(settings));
    if (map == handle_object_maps().end())
        return false;
    return map->value.remove(handle_id);
}

// https://w3c.github.io/webdriver-bidi/#get-shared-id-for-a-node
static Optional<String> get_shared_id_for_a_node(DOM::Node const& node)
{
    // 1. Let node be unwrapped node.
    // 2. If node does not implement Node, return null.
    // 3. Let navigable be node's node navigable.
    auto navigable = node.navigable();

    // 4. If navigable is null, return null.
    if (!navigable || !navigable->active_browsing_context())
        return {};

    // 5. Return get or create a node reference with session, navigable and node.
    return get_or_create_a_node_reference(*navigable->active_browsing_context(), node);
}

// https://w3c.github.io/webdriver-bidi/#deserialize-shared-reference
ErrorOr<GC::Ref<DOM::Node>, Error> deserialize_shared_reference(JsonObject const& shared_reference, HTML::EnvironmentSettingsObject& settings)
{
    // 1. Assert shared reference matches the script.SharedReference production.
    // 2. Let navigable be get the navigable with realm.
    // https://w3c.github.io/webdriver-bidi/#get-the-navigable
    auto* window = Bindings::window_from_global_object(settings.global_object());
    auto navigable = window ? window->associated_document().navigable() : nullptr;

    // 3. If navigable is null, return error with error code no such node.
    if (!navigable)
        return Error::from_code(ErrorCode::NoSuchNode, "Realm is not the realm of a window"sv);

    // 4. Let shared id be the value of the sharedId field of shared reference.
    auto shared_id = shared_reference.get_string("sharedId"sv).value();

    // 5. Let node be result of trying to get a node with session, navigable and shared id.
    // NB: Getting a node looks it up in the node id map of navigable's browsing context group, so a node of another
    //     browsing context group is not found.
    auto node = get_node(shared_id);
    auto browsing_context_group_id = [](GC::Ptr<HTML::BrowsingContext> browsing_context) -> Optional<u64> {
        if (!browsing_context || !browsing_context->top_level_browsing_context())
            return {};
        return browsing_context->top_level_browsing_context()->browsing_context_group_id();
    };
    if (node && browsing_context_group_id(node->document().browsing_context()) != browsing_context_group_id(navigable->active_browsing_context()))
        node = nullptr;

    // 6. If node is null, return error with error code no such node.
    if (!node)
        return Error::from_code(ErrorCode::NoSuchNode, "Node not found"sv);

    // 7. Let environment settings be the environment settings object whose realm execution context's Realm component
    //    is realm.
    // 8. If node's node document's origin is not same origin domain with environment settings's origin then return
    //    error with error code no such node.
    if (!node->document().origin().is_same_origin_domain(settings.origin()))
        return Error::from_code(ErrorCode::NoSuchNode, "Node is not accessible from the realm"sv);

    // 9. Let realm global object be the global object of the realm.
    // 10. If the realm global object is SandboxWindowProxy object, set node to the SandboxProxy wrapping node in the
    //     realm.
    // NB: The Rust bindings wrap the node in the realm.

    // 11. Return success with data node.
    return GC::Ref { *node };
}

using StringSteps = void (*)(void* context, ReadonlyBytes);

// NB: Called by the Rust bindings, in Bindings/Rust/src/webdriver/bidi.rs, which serialize and deserialize remote
//     values.
extern "C" {
void web_bidi_serialize_node(JSONBuilder&, HTML::EnvironmentSettingsObject&, DOM::Node&, RemoteValueSerializationOptions const&, ResultOwnership);

void web_bidi_set_handle(HTML::EnvironmentSettingsObject&, ReadonlyBytes handle_id, GC::Cell& target);
GC::Cell* web_bidi_get_handle(HTML::EnvironmentSettingsObject&, ReadonlyBytes handle_id);
void web_bidi_realm_id(HTML::EnvironmentSettingsObject&, void* context, StringSteps);
bool web_bidi_get_shared_id_for_a_node(DOM::Node&, void* context, StringSteps);
bool web_bidi_window_proxy_navigable_id(HTML::WindowProxy&, void* context, StringSteps);
u8 web_bidi_collection_kind(Bindings::Wrappable const&);
u8 web_bidi_node_properties(DOM::Node&, void* context, JSONNodeSteps);
DOM::Node* web_bidi_shadow_root_of(DOM::Node&);
DOM::Node* web_bidi_deserialize_shared_reference(Optional<Error>&, HTML::EnvironmentSettingsObject&, ReadonlyBytes shared_id);
}

JsonValue serialize_node_as_a_remote_value(DOM::Node& node, SerializationOptions const& serialization_options, ResultOwnership ownership_type, HTML::EnvironmentSettingsObject& settings)
{
    auto options = RemoteValueSerializationOptions::from(serialization_options);
    return build_json_value([&](JSONBuilder& builder) {
        web_bidi_serialize_node(builder, settings, node, options, ownership_type);
    });
}

// https://w3c.github.io/webdriver-bidi/#handle-for-an-object
void web_bidi_set_handle(HTML::EnvironmentSettingsObject& settings, ReadonlyBytes handle_id, GC::Cell& target)
{
    // 3. Let handle map be realm's handle object map
    // 4. Set handle map[handle id] to object.
    handle_object_maps().ensure(realm_id(settings)).set(String::from_utf8_without_validation(handle_id), GC::Root { target });
}

// https://w3c.github.io/webdriver-bidi/#deserialize-remote-object-reference
GC::Cell* web_bidi_get_handle(HTML::EnvironmentSettingsObject& settings, ReadonlyBytes handle_id)
{
    // 2. Let handle map be realm's handle object map
    // 3. If handle map does not contain handle id, then return error with error code no such handle.
    auto handle_map = handle_object_maps().find(realm_id(settings));
    if (handle_map == handle_object_maps().end())
        return nullptr;
    auto object = handle_map->value.find(StringView { handle_id });
    if (object == handle_map->value.end())
        return nullptr;

    // 4. Return success with data handle map[handle id].
    return object->value.ptr();
}

void web_bidi_realm_id(HTML::EnvironmentSettingsObject& settings, void* context, StringSteps steps)
{
    auto id = realm_id(settings);
    steps(context, id.bytes());
}

bool web_bidi_get_shared_id_for_a_node(DOM::Node& node, void* context, StringSteps steps)
{
    auto shared_id = get_shared_id_for_a_node(node);
    if (!shared_id.has_value())
        return false;
    steps(context, shared_id->bytes());
    return true;
}

bool web_bidi_window_proxy_navigable_id(HTML::WindowProxy& window_proxy, void* context, StringSteps steps)
{
    auto navigable = window_proxy.navigable();
    if (!navigable)
        return false;
    auto id = navigable_id(*navigable);
    steps(context, id.bytes());
    return true;
}

u8 web_bidi_collection_kind(Bindings::Wrappable const& wrappable)
{
    if (is<DOM::NodeList>(wrappable))
        return 1;
    if (is<DOM::HTMLCollection>(wrappable))
        return 2;
    return 0;
}

// NB: Part of serialize as a remote value for a platform object that implements Node: the members of serialized that
//     are not remote values, in their order, which the Rust bindings complete with the children and the shadow root.
u8 web_bidi_node_properties(DOM::Node& node, void* context, JSONNodeSteps steps)
{
    // 1. Let serialized be a map.
    JsonObject serialized;

    // 2. Set serialized["nodeType"] to Get(value, "nodeType").
    serialized.set("nodeType"sv, node.node_type());

    // 3. Set node value to Get(value, "nodeValue").
    // 4. If node value is not null set serialized["nodeValue"] to node value.
    if (auto node_value = node.node_value(); node_value.has_value())
        serialized.set("nodeValue"sv, to_utf8(*node_value));

    // 5. If value implements Element or Attr:
    if (auto const* element = as_if<DOM::Element>(node)) {
        // 1. Set serialized["localName"] to Get(value, "localName").
        serialized.set("localName"sv, to_utf8(element->local_name()));

        // 2. Set serialized["namespaceURI"] to Get(value, "namespaceURI")
        if (auto const& namespace_uri = element->namespace_uri(); namespace_uri.has_value())
            serialized.set("namespaceURI"sv, to_utf8(*namespace_uri));
        else
            serialized.set("namespaceURI"sv, JsonValue {});
    } else if (auto const* attr = as_if<DOM::Attr>(node)) {
        serialized.set("localName"sv, to_utf8(attr->local_name()));
        if (auto const& namespace_uri = attr->namespace_uri(); namespace_uri.has_value())
            serialized.set("namespaceURI"sv, to_utf8(*namespace_uri));
        else
            serialized.set("namespaceURI"sv, JsonValue {});
    }

    // 6. Let child node count be the size of value's children.
    // 7. Set serialized["childNodeCount"] to child node count.
    serialized.set("childNodeCount"sv, node.child_count());

    // 10. If value implements Element:
    if (auto* element = as_if<DOM::Element>(node)) {
        // 1. Let attributes be a new map.
        JsonObject attributes;

        // 2. For each attribute in value's attribute list:
        element->for_each_attribute([&](DOM::Attr const& attribute) {
            // 1. Let name be attribute's qualified name
            // 2. Let value be attribute's value.
            // 3. Set attributes[name] to value
            attributes.set(to_utf8(attribute.name()), to_utf8(attribute.value()));
        });

        // 3. Set serialized["attributes"] to attributes.
        serialized.set("attributes"sv, move(attributes));
    }

    // 11. If value implements ShadowRoot, set serialized["mode"] to value's mode.
    auto const* shadow_root = as_if<DOM::ShadowRoot>(node);
    if (shadow_root)
        serialized.set("mode"sv, shadow_root->mode() == Bindings::ShadowRootMode::Closed ? "closed"sv : "open"sv);

    lend_json_nodes(serialized, context, steps);

    if (!shadow_root)
        return 0;
    return shadow_root->mode() == Bindings::ShadowRootMode::Closed ? 3 : 1;
}

DOM::Node* web_bidi_shadow_root_of(DOM::Node& element)
{
    return as<DOM::Element>(element).shadow_root().ptr();
}

DOM::Node* web_bidi_deserialize_shared_reference(Optional<Error>& error, HTML::EnvironmentSettingsObject& settings, ReadonlyBytes shared_id)
{
    JsonObject shared_reference;
    shared_reference.set("sharedId"sv, String::from_utf8_without_validation(shared_id));
    auto node = deserialize_shared_reference(shared_reference, settings);
    if (node.is_error()) {
        error = node.release_error();
        return nullptr;
    }
    return node.release_value().ptr();
}

}
