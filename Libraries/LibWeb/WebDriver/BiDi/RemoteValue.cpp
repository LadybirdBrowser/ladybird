/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Random.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/WebDriver/BiDi/BiDi.h>
#include <LibWeb/WebDriver/BiDi/RemoteValue.h>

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
extern "C" {
void web_bidi_end_session();
DOM::Node* web_bidi_deserialize_shared_reference(Optional<Error>&, HTML::EnvironmentSettingsObject&, ReadonlyBytes shared_id);
}

void forget_all_realms()
{
    web_bidi_end_session();
    other_realm_ids().clear();
}

// https://w3c.github.io/webdriver-bidi/#deserialize-shared-reference
ErrorOr<GC::Ref<DOM::Node>, Error> deserialize_shared_reference(JsonObject const& shared_reference, HTML::EnvironmentSettingsObject& settings)
{
    Optional<Error> error;
    if (auto* node = web_bidi_deserialize_shared_reference(error, settings, shared_reference.get_string("sharedId"sv)->bytes()))
        return *node;
    return error.release_value();
}

using StringSteps = void (*)(void* context, ReadonlyBytes);

// NB: Called by the Rust bindings, in Bindings/Rust/src/webdriver/bidi.rs, which serialize and deserialize remote
//     values.
extern "C" {
void web_bidi_realm_id(HTML::EnvironmentSettingsObject&, void* context, StringSteps);
bool web_bidi_window_proxy_navigable_id(HTML::WindowProxy&, void* context, StringSteps);
bool web_bidi_are_in_the_same_browsing_context_group(DOM::Document const&, HTML::LocalNavigable&);
}

void web_bidi_realm_id(HTML::EnvironmentSettingsObject& settings, void* context, StringSteps steps)
{
    auto id = realm_id(settings);
    steps(context, id.bytes());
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

bool web_bidi_are_in_the_same_browsing_context_group(DOM::Document const& document, HTML::LocalNavigable& navigable)
{
    auto browsing_context_group_id = [](GC::Ptr<HTML::BrowsingContext const> browsing_context) -> Optional<u64> {
        if (!browsing_context || !browsing_context->top_level_browsing_context())
            return {};
        return browsing_context->top_level_browsing_context()->browsing_context_group_id();
    };
    return browsing_context_group_id(document.browsing_context()) == browsing_context_group_id(navigable.active_browsing_context());
}

}
