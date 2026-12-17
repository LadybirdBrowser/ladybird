/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Random.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/HTMLCollection.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/NodeList.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/WebDriver/BiDi/BiDi.h>
#include <LibWeb/WebDriver/BiDi/RemoteValue.h>
#include <LibWeb/WebDriver/ElementReference.h>

namespace Web::WebDriver::BiDi {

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
    if (auto* window = as_if<HTML::Window>(settings.global_object_impl())) {
        auto id = window->associated_document().id();
        return MUST(String::formatted("{}.{}", id.namespace_id, id.local_id));
    }

    return other_realm_ids().ensure(&settings, [] { return generate_random_uuid(); });
}

// NB: Defined in Bindings/Rust/src/webdriver/bidi.rs.
extern "C" void web_bidi_end_session();

void forget_all_realms()
{
    web_bidi_end_session();
    other_realm_ids().clear();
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
    auto* window = as_if<HTML::Window>(settings.global_object_impl());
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
void web_bidi_realm_id(HTML::EnvironmentSettingsObject&, void* context, StringSteps);
bool web_bidi_get_shared_id_for_a_node(DOM::Node&, void* context, StringSteps);
bool web_bidi_window_proxy_navigable_id(HTML::WindowProxy&, void* context, StringSteps);
u8 web_bidi_collection_kind(Bindings::Wrappable const&);
DOM::Node* web_bidi_deserialize_shared_reference(Optional<Error>&, HTML::EnvironmentSettingsObject&, ReadonlyBytes shared_id);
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
