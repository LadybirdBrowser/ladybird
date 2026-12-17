/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashTable.h>
#include <AK/JsonArray.h>
#include <LibGC/Function.h>
#include <LibWeb/ARIA/Roles.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/Navigable.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/WebDriver/BiDi/BiDi.h>
#include <LibWeb/WebDriver/BiDi/Network.h>
#include <LibWeb/WebDriver/BiDi/RemoteValue.h>
#include <LibWeb/WebDriver/JSON.h>

namespace Web::WebDriver::BiDi {

static thread_local bool g_is_active { false };

bool is_active()
{
    return g_is_active;
}

static BiDiSessionState& state()
{
    static auto& state = *new BiDiSessionState;
    return state;
}

static HashTable<String>& enabled_events()
{
    static auto& events = *new HashTable<String>;
    return events;
}

static EventSink& event_sink()
{
    static auto& sink = *new EventSink;
    return sink;
}

static void install_console_clients_for_existing_documents();

// NB: Defined in Bindings/Rust/src/webdriver/bidi.rs.
extern "C" {
void web_bidi_install_console_steps_client(HTML::EnvironmentSettingsObject&);
bool web_bidi_run_command(Optional<Error>&, HTML::Navigable&, ReadonlyBytes method, ReadonlySpan<JSONNode> params, GC::Function<void(Response)>& on_complete);
void web_bidi_realm_is_ready(HTML::EnvironmentSettingsObject&, bool emit_realm_created);
void web_bidi_forget_realm(HTML::EnvironmentSettingsObject&);
}

// NB: The ids of the realms that are reported as destroyed, whose documents are not destroyed yet.
static HashTable<String>& destroyed_realm_ids()
{
    static auto& ids = *new HashTable<String>;
    return ids;
}

void set_session_state(BiDiSessionState session_state)
{
    auto was_active = g_is_active;

    enabled_events().clear();
    for (auto const& event_name : session_state.enabled_events)
        enabled_events().set(event_name);

    state() = move(session_state);
    g_is_active = state().is_active;
    network_session_state_changed();

    // NB: The documents that existed before the session started run the console steps from now on.
    if (g_is_active && !was_active)
        install_console_clients_for_existing_documents();

    // NB: The objects the handles of a session that ended name are not kept alive any longer.
    if (!g_is_active && was_active) {
        forget_all_realms();
        destroyed_realm_ids().clear();
    }
}

BiDiSessionState const& session_state()
{
    return state();
}

bool is_event_enabled(StringView event_name)
{
    return enabled_events().contains(event_name);
}

void set_event_sink(EventSink sink)
{
    event_sink() = move(sink);
}

// https://w3c.github.io/webdriver-bidi/#type-browsingContext-Browsingcontext
// For navigables with an associated WebDriver window handle the navigable id must be the same as the window handle.
String navigable_id(HTML::Navigable const& navigable)
{
    if (auto const* traversable = as_if<HTML::LocalTraversableNavigable>(navigable); traversable && !traversable->window_handle().is_empty())
        return traversable->window_handle().to_utf8();

    // NB: This is how the browser process names a navigable that is not a top-level traversable.
    return MUST(String::formatted("{}-{}", navigable.id().namespace_id, navigable.id().local_id));
}

void emit_event(HTML::Navigable const& navigable, String name, JsonValue params)
{
    if (event_sink().on_event)
        event_sink().on_event(navigable, name, move(params));
}

void navigation_event(HTML::Navigable const& navigable, StringView event_name, Optional<Utf16String> const& navigation_id, URL::URL const& url)
{
    if (event_sink().on_navigation_event)
        event_sink().on_navigation_event(navigable, event_name, navigation_id, url);
}

void document_is_ready_for_scripts(DOM::Document& document)
{
    ensure_console_steps_run_for(document);

    // https://w3c.github.io/webdriver-bidi/#event-script-realmCreated
    // When any of the set up a window environment settings object, set up a worker environment settings object or set up
    // a worklet environment settings object algorithms are invoked, immediately prior to returning the settings object:
    // AD-HOC: The settings object of a window is set up before the window has an associated Document with a navigable,
    //         when getting its realm info returns null. The realm is reported as created once its document is active
    //         in a navigable instead.
    auto navigable = document.navigable();
    auto emit_realm_created = is_event_enabled("script.realmCreated"sv) && navigable && navigable->active_document().ptr() == &document;

    // https://w3c.github.io/webdriver-bidi/#run-webdriver-bidi-preload-scripts
    web_bidi_realm_is_ready(document.relevant_settings_object(), emit_realm_created);
}

// https://w3c.github.io/webdriver-bidi/#event-script-realmDestroyed
void unloading_document_cleanup_steps(DOM::Document& document)
{
    auto& settings = document.relevant_settings_object();

    // 1. Let related navigables be an empty set.
    // 2. Append document's navigable to related navigables.
    auto navigable = document.navigable();

    // 3. For each worklet global scope in document's worklet global scopes:
    // FIXME: Report the realms of worklets.

    // 4. Let environment settings be the environment settings object whose relevant global object's associated Document
    //    is document.
    // 5. Let realm be environment settings' realm execution context's Realm component.
    // 6. Let realm id be the realm id for realm.
    // 7. Let params be a map matching the script.RealmDestroyedParameters production, with the realm field set to realm
    //    id.
    // 8. Let body be a map matching the script.RealmDestroyed production, with the params field set to params.
    // 9. For each session in the set of sessions for which an event is enabled given "script.realmDestroyed" and
    //    related navigables:
    //     1. Emit an event with session and body.
    // NB: A document whose unloading destroys it runs the unloading document cleanup steps when it is unloaded and again
    //     when it is destroyed, while its realm is destroyed once.
    auto id = realm_id(settings);
    if (destroyed_realm_ids().remove(id))
        return;
    destroyed_realm_ids().set(id);

    if (navigable && is_event_enabled("script.realmDestroyed"sv)) {
        JsonObject params;
        params.set("realm"sv, move(id));
        emit_event(*navigable, "script.realmDestroyed"_string, move(params));
    }

    // NB: The realm is discarded, and the objects its handles name with it.
    web_bidi_forget_realm(settings);
}

void run_command(HTML::Navigable& navigable, StringView method, JsonObject const& params, OnCommandComplete on_complete)
{
    Optional<Error> error;
    lend_json_nodes(params, [&](ReadonlySpan<JSONNode> nodes) {
        if (!web_bidi_run_command(error, navigable, method.bytes(), nodes, *on_complete))
            on_complete->function()(error.release_value());
    });
}

void ensure_console_steps_run_for(DOM::Document& document)
{
    // NB: A document that has a DevTools console runs the console steps through its client.
    if (document.devtools_console())
        return;

    web_bidi_install_console_steps_client(document.relevant_settings_object());
}

static void install_console_clients_for_existing_documents()
{
    for (auto& navigable : HTML::all_local_navigables()) {
        if (auto document = navigable.active_document())
            ensure_console_steps_run_for(*document);
    }
}

using StringSteps = void (*)(void* context, ReadonlyBytes);

// NB: Called by the Rust bindings, in Bindings/Rust/src/webdriver/bidi.rs.
extern "C" {
bool web_bidi_is_active(ReadonlyBytes event_name);
void web_bidi_emit_event(HTML::EnvironmentSettingsObject&, ReadonlyBytes name, void* context, JSONCloneSteps);
void web_bidi_window_navigable_id(HTML::EnvironmentSettingsObject&, bool top_level_traversable, void* context, StringSteps);
HTML::EnvironmentSettingsObject* web_bidi_active_document_settings(HTML::Navigable&, bool& execution_ready);
void web_bidi_lend_preload_scripts(void* context, JSONNodeSteps);
void web_bidi_complete_command(GC::Function<void(Response)>& on_complete, void* context, JSONCloneSteps);
void web_bidi_run_activation_notification_steps(HTML::EnvironmentSettingsObject&);
bool web_bidi_accessibility_attribute(DOM::Node&, bool name, void* context, StringSteps);
bool web_bidi_content_navigable_id(DOM::Node&, void* context, StringSteps);
}

bool web_bidi_is_active(ReadonlyBytes event_name)
{
    return is_active() && (event_name.is_empty() || is_event_enabled(StringView { event_name }));
}

// https://w3c.github.io/webdriver-bidi/#get-related-navigables
static GC::Ptr<HTML::Navigable> related_navigable(HTML::EnvironmentSettingsObject& settings)
{
    // FIXME: Return the navigables of the owner set of a WorkerGlobalScope.
    if (auto* window = as_if<HTML::Window>(settings.global_object_impl()))
        return window->associated_document().navigable();
    return nullptr;
}

void web_bidi_emit_event(HTML::EnvironmentSettingsObject& settings, ReadonlyBytes name, void* context, JSONCloneSteps steps)
{
    if (auto navigable = related_navigable(settings))
        emit_event(*navigable, String::from_utf8_without_validation(name), json_clone(context, steps).release_value());
}

void web_bidi_window_navigable_id(HTML::EnvironmentSettingsObject& settings, bool top_level_traversable, void* context, StringSteps steps)
{
    auto navigable = related_navigable(settings);
    if (!navigable)
        return;
    auto id = navigable_id(top_level_traversable ? *navigable->top_level_traversable() : *navigable);
    steps(context, id.bytes());
}

HTML::EnvironmentSettingsObject* web_bidi_active_document_settings(HTML::Navigable& navigable, bool& execution_ready)
{
    auto* local_navigable = as_if<HTML::LocalNavigable>(navigable);
    auto document = local_navigable ? local_navigable->active_document() : nullptr;
    if (!document)
        return nullptr;
    auto& settings = document->relevant_settings_object();
    execution_ready = settings.execution_ready;
    return &settings;
}

// NB: Part of collect nodes using accessibility attributes: the computed role, or the accessible name, of the element.
bool web_bidi_accessibility_attribute(DOM::Node& node, bool name, void* context, StringSteps steps)
{
    auto& element = as<DOM::Element>(node);
    if (!name) {
        auto role = element.role_or_default();
        if (!role.has_value())
            return false;
        auto role_name = ARIA::role_name(*role).to_utf8();
        steps(context, role_name.bytes());
        return true;
    }
    auto accessible_name = element.accessible_name(element.document());
    if (accessible_name.is_error())
        return false;
    auto utf8_name = accessible_name.value().to_utf8();
    steps(context, utf8_name.bytes());
    return true;
}

bool web_bidi_content_navigable_id(DOM::Node& node, void* context, StringSteps steps)
{
    auto* navigable_container = as_if<HTML::NavigableContainer>(node);
    auto content_navigable = navigable_container ? navigable_container->content_navigable() : nullptr;
    if (!content_navigable)
        return false;
    auto id = navigable_id(*content_navigable);
    steps(context, id.bytes());
    return true;
}

void web_bidi_lend_preload_scripts(void* context, JSONNodeSteps steps)
{
    auto strings = [](Vector<String> const& strings) {
        JsonArray array;
        for (auto const& string : strings)
            array.must_append(string);
        return array;
    };
    JsonArray preload_scripts;
    for (auto const& preload_script : session_state().preload_scripts) {
        JsonObject object;
        object.set("functionDeclaration"sv, preload_script.function_declaration);
        object.set("arguments"sv, preload_script.arguments);
        if (preload_script.contexts.has_value())
            object.set("contexts"sv, strings(*preload_script.contexts));
        if (preload_script.sandbox.has_value())
            object.set("sandbox"sv, *preload_script.sandbox);
        object.set("userContexts"sv, strings(preload_script.user_contexts));
        preload_scripts.must_append(move(object));
    }
    lend_json_nodes(preload_scripts, context, steps);
}

void web_bidi_complete_command(GC::Function<void(Response)>& on_complete, void* context, JSONCloneSteps steps)
{
    on_complete.function()(json_clone(context, steps));
}

// https://html.spec.whatwg.org/multipage/interaction.html#activation-notification
void web_bidi_run_activation_notification_steps(HTML::EnvironmentSettingsObject& settings)
{
    // AD-HOC: Notify the window of the realm, the way a user interaction with its document does.
    if (auto* window = as_if<HTML::Window>(settings.global_object_impl()))
        window->notify_about_user_activation();
}

}
