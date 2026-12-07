/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashTable.h>
#include <AK/JsonArray.h>
#include <AK/StringBuilder.h>
#include <AK/Time.h>
#include <LibGC/Function.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/Navigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/WebDriver/BiDi/BiDi.h>
#include <LibWeb/WebDriver/BiDi/Network.h>
#include <LibWeb/WebDriver/BiDi/RemoteValue.h>
#include <LibWeb/WebDriver/BiDi/Script.h>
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

// NB: Defined in Bindings/Rust/src/webdriver/bidi.rs, which gives the console of the realm of the settings object a
//     client that prints nothing, such that the console steps run for it.
extern "C" void web_bidi_install_console_steps_client(HTML::EnvironmentSettingsObject&);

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
        fail_all_pending_evaluations();
        clear_all_handle_object_maps();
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

// https://w3c.github.io/webdriver-bidi/#event-script-realmCreated
static void emit_realm_created(DOM::Document& document)
{
    if (!is_event_enabled("script.realmCreated"sv))
        return;

    auto navigable = document.navigable();
    if (!navigable || navigable->active_document().ptr() != &document)
        return;

    // 1. Let environment settings be the newly created environment settings object.
    // 2. Let realm info be the result of get the realm info given environment settings.
    // 3. If realm info is null, return.
    auto realm_info = get_the_realm_info(document.relevant_settings_object());
    if (!realm_info.has_value())
        return;

    // 4. Let related navigables be the result of get related navigables given environment settings.
    // 5. Let body be a map matching the script.RealmCreated production, with the params field set to realm info.
    // 6. For each session in the set of sessions for which an event is enabled given "script.realmCreated" and related
    //    navigables:
    //     1. Emit an event with session and body.
    emit_event(*navigable, "script.realmCreated"_string, realm_info.release_value());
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
    emit_realm_created(document);

    // https://w3c.github.io/webdriver-bidi/#run-webdriver-bidi-preload-scripts
    run_webdriver_bidi_preload_scripts(document.relevant_settings_object());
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
    clear_handle_object_map(settings);
    fail_pending_evaluations(settings);
}

// https://w3c.github.io/webdriver-bidi/#get-related-navigables
static GC::Ptr<HTML::Navigable> related_navigable(HTML::EnvironmentSettingsObject& settings)
{
    // 1. Let related navigables be an empty set.
    // 2. If settings' relevant global object is a Window:
    //     1. Let navigable be relevant global object's associated Document's node navigable.
    //     2. If navigable is not null, append navigable to related navigables.
    // FIXME: 3. Otherwise if the global object specified by settings is a WorkerGlobalScope, for each owner in the global
    //           object's owner set:
    if (auto* window = Bindings::window_from_global_object(settings.global_object()))
        return window->associated_document().navigable();

    // 4. Return related navigables.
    return nullptr;
}

// https://w3c.github.io/webdriver-bidi/#event-log-entryAdded
// NB: The console steps given the method of the console and the steps of the Rust bindings that give the text of the
//     arguments, their serialized args and the stack trace, which compute them.
static void console_steps(HTML::EnvironmentSettingsObject& settings, StringView method, void* context, JSONCloneSteps steps)
{
    auto navigable = related_navigable(settings);
    if (!navigable)
        return;

    // 1. For each session in active BiDi sessions:

    // 1. If method is "error" or "assert", let level be "error". If method is "debug" or "trace" let level be "debug". If
    //    method is "warn", let level be "warn". Otherwise let level be "info".
    auto level = "info"sv;
    if (method.is_one_of("error"sv, "assert"sv))
        level = "error"sv;
    else if (method.is_one_of("debug"sv, "trace"sv))
        level = "debug"sv;
    else if (method == "warn"sv)
        level = "warn"sv;

    // 2. Let timestamp be a time value representing the current date and time in UTC.
    auto timestamp = UnixDateTime::now().milliseconds_since_epoch();

    // 3. Let text be an empty string.
    // 4. If Type(args[0]) is String, and args[0] contains a formatting specifier, let formatted args be Formatter(args).
    //    Otherwise let formatted args be args.
    // 5. For each arg in formatted args:
    // 6. Let realm be the realm id of the current Realm Record.
    // 7. Let serialized args be a new list.
    // 8. Let serialization options be a map matching the script.SerializationOptions production with the fields set to
    //    their default values.
    // 9. For each arg of args:
    // NB: The Rust bindings give the text, the serialized args and the stack, which is the current stack trace
    //     unless the console method is a trace.
    auto text_and_args = json_clone(context, steps).release_value();
    auto& parts = text_and_args.as_array();

    // 10. Let source be the result of get the source given current Realm Record.
    auto source = get_the_source(settings);

    // 11. Let stack be the current stack trace.
    auto stack = parts.at(2).as_object();

    // 12. Let entry be a map matching the log.ConsoleLogEntry production, with the the level field set to level, the
    //     text field set to text, the timestamp field set to timestamp, the stackTrace field set to stack, the method
    //     field set to method, the source field set to source, and the args field set to serialized args.
    JsonObject entry;
    entry.set("type"sv, "console"sv);
    entry.set("level"sv, level);
    entry.set("text"sv, parts.at(0).as_string());
    entry.set("timestamp"sv, timestamp);
    entry.set("stackTrace"sv, move(stack));
    entry.set("method"sv, method);
    entry.set("source"sv, move(source));
    entry.set("args"sv, parts.at(1).as_array());

    // 13. Let body be a map matching the log.EntryAdded production, with the params field set to entry.
    // 14. Let settings be the current settings object
    // 15. Let related navigables be the result of get related navigables given settings.
    // 16. If event is enabled with session, "log.entryAdded" and related navigables, emit an event with session and body.
    //     Otherwise, buffer a log event with session, related browsing contexts, and body.
    // NB: WebDriver emits the event, or buffers it.
    emit_event(*navigable, "log.entryAdded"_string, move(entry));
}

// https://w3c.github.io/webdriver-bidi/#event-log-entryAdded
// NB: The error reporting steps given the text of the error and the steps of the Rust bindings that append its stack
//     trace, which compute them.
static void error_reporting_steps(HTML::EnvironmentSettingsObject& settings, String message, void* context, JSONCloneSteps stack_steps)
{
    // 1. If handled is true return.
    // NB: The caller only runs these steps for an error that is not handled.

    // 2. Let settings be script's settings object.
    auto navigable = related_navigable(settings);
    if (!navigable)
        return;

    // 3. Let timestamp be a time value representing the current date and time in UTC.
    auto timestamp = UnixDateTime::now().milliseconds_since_epoch();

    // 4. Let stack be the stack trace for an exception with the exception corresponding to the error being reported.
    auto stack = json_clone(context, stack_steps).release_value();

    // 5. Let source be the result of get the source given current Realm Record.
    auto source = get_the_source(settings);

    // 6. Let entry be a map matching the log.JavascriptLogEntry production, with level set to "error", text set to
    //    message, source set to source, timestamp set to timestamp, and the stackTrace field set to stack.
    JsonObject entry;
    entry.set("type"sv, "javascript"sv);
    entry.set("level"sv, "error"sv);
    entry.set("text"sv, move(message));
    entry.set("source"sv, move(source));
    entry.set("timestamp"sv, timestamp);
    entry.set("stackTrace"sv, move(stack));

    // 7. Let body be a map matching the log.EntryAdded production, with the params field set to entry.
    // 8. Let related navigables be the result of get related navigables given settings.
    // 9. For each session in active BiDi sessions:
    //     1. If event is enabled with session, "log.entryAdded" and related navigables, emit an event with session and
    //        body.
    //        Otherwise, buffer a log event with session, related browsing contexts, and body.
    // NB: WebDriver emits the event, or buffers it.
    emit_event(*navigable, "log.entryAdded"_string, move(entry));
}

void ensure_console_steps_run_for(DOM::Document& document)
{
    // NB: A document that has a console client of its own runs the console steps through it.
    if (document.console_client())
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

// NB: Called by the Rust bindings, in Bindings/Rust/src/webdriver/bidi.rs.
extern "C" {
bool web_bidi_is_active();
void web_bidi_error_reporting_steps(HTML::EnvironmentSettingsObject&, ReadonlyBytes text, void* context, JSONCloneSteps stack_steps);
void web_bidi_console_steps(HTML::EnvironmentSettingsObject&, ReadonlyBytes method, void* context, JSONCloneSteps steps);
}

bool web_bidi_is_active()
{
    return is_active();
}

void web_bidi_error_reporting_steps(HTML::EnvironmentSettingsObject& settings, ReadonlyBytes text, void* context, JSONCloneSteps stack_steps)
{
    error_reporting_steps(settings, String::from_utf8_without_validation(text), context, stack_steps);
}

void web_bidi_console_steps(HTML::EnvironmentSettingsObject& settings, ReadonlyBytes method, void* context, JSONCloneSteps steps)
{
    console_steps(settings, StringView { method }, context, steps);
}

}
