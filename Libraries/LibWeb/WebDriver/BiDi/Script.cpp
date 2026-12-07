/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/JsonArray.h>
#include <LibGC/Function.h>
#include <LibGC/Root.h>
#include <LibGC/RootVector.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Navigable.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/WebDriver/BiDi/BiDi.h>
#include <LibWeb/WebDriver/BiDi/RemoteValue.h>
#include <LibWeb/WebDriver/BiDi/Script.h>
#include <LibWeb/WebDriver/JSON.h>

namespace Web::WebDriver::BiDi {

// https://w3c.github.io/webdriver-bidi/#default-user-context
// FIXME: Support user contexts other than the default user context.
static constexpr auto DEFAULT_USER_CONTEXT_ID = "default"sv;

static Error invalid_argument(StringView message)
{
    return Error::from_code(ErrorCode::InvalidArgument, message);
}

static Error no_such_frame()
{
    return Error::from_code(ErrorCode::NoSuchFrame, "Realm not found"sv);
}

// https://w3c.github.io/webdriver-bidi/#get-the-realm-info
Optional<JsonObject> get_the_realm_info(HTML::EnvironmentSettingsObject& environment_settings)
{
    // 1. Let realm be environment settings' realm execution context's Realm component.

    // 2. Let realm id be the realm id for realm.
    auto id = realm_id(environment_settings);

    // 3. Let origin be the serialization of an origin given environment settings's origin.
    auto origin = environment_settings.origin().serialize();

    // 4. Let global object be the global object specified by environment settings
    auto& global_object = environment_settings.global_object();

    // 5. Run the steps under the first matching condition:
    // -> global object is a Window object
    if (auto* window = Bindings::window_from_global_object(global_object)) {
        // 1. Let document be environment settings' relevant global object's associated Document.
        auto& document = window->associated_document();

        // 2. Let navigable be document's node navigable.
        auto navigable = document.navigable();

        // 3. If navigable is null, return null.
        if (!navigable)
            return {};

        // 4. Let navigable id be the navigable id for navigable.
        // 5. Let user context id be the user context id of navigable's associated user context
        // 6. Let realm info be a map matching the script.WindowRealmInfo production, with the realm field set to realm
        //    id, the origin field set to origin, the context field set to navigable id and the userContext field set to
        //    user context id.
        JsonObject realm_info;
        realm_info.set("realm"sv, move(id));
        realm_info.set("origin"sv, move(origin));
        realm_info.set("type"sv, "window"sv);
        realm_info.set("context"sv, navigable_id(*navigable));
        realm_info.set("userContext"sv, DEFAULT_USER_CONTEXT_ID);
        return realm_info;
    }

    // FIXME: -> global object is SandboxWindowProxy object
    // FIXME: -> global object is a WorkerGlobalScope or WorkletGlobalScope object

    // -> Otherwise:
    //    1. Let realm info be null.
    return {};
}

// https://w3c.github.io/webdriver-bidi/#get-the-source
JsonObject get_the_source(HTML::EnvironmentSettingsObject& environment_settings)
{
    // 1. Let realm be the realm id for source realm.
    auto settings = realm_id(environment_settings);

    // 2. Let environment settings be the environment settings object whose realm execution context's Realm component
    //    is source realm.

    // 3. If environment settings has a associated Document:
    //     1. Let document be environment settings’ associated Document.
    //     2. Let navigable be document’s node navigable.
    //     3. Let navigable id be the navigable id for navigable if navigable is not null.
    //     4. Let user context id be the user context id of navigable's associated user context.
    //    Otherwise let navigable be null.
    GC::Ptr<HTML::Navigable> navigable;
    if (auto* window = Bindings::window_from_global_object(environment_settings.global_object()))
        navigable = window->associated_document().navigable();

    // 4. Let source be a map matching the script.Source production with the realm field set to realm, the context field
    //    set to navigable id if navigable is not null, or unset otherwise, and the userContext field set to user context
    //    id if |navigable is not null, or unset otherwise.
    JsonObject source;
    source.set("realm"sv, move(settings));
    if (navigable) {
        source.set("context"sv, navigable_id(*navigable));
        source.set("userContext"sv, DEFAULT_USER_CONTEXT_ID);
    }

    // 5. Return source.
    return source;
}

// https://w3c.github.io/webdriver-bidi/#get-a-realm-from-a-target
// NB: The browser process routes the command to the process hosting the navigable of the target, which is the given
//     navigable.
static ErrorOr<HTML::EnvironmentSettingsObject*, Error> get_a_realm_from_a_target(HTML::Navigable& navigable, JsonObject const& params)
{
    auto target_value = params.get("target"sv);
    if (!target_value.has_value() || !target_value->is_object())
        return invalid_argument("Parameter 'target' must be an object"sv);
    auto const& target = target_value->as_object();

    // 1. If target matches the script.ContextTarget production:
    if (target.has("context"sv)) {
        // 1. Let sandbox be null.
        // 2. If target contains "sandbox", set sandbox to target["sandbox"].
        Optional<String> sandbox;
        if (auto sandbox_value = target.get("sandbox"sv); sandbox_value.has_value()) {
            if (!sandbox_value->is_string())
                return invalid_argument("Parameter 'sandbox' must be a string"sv);
            sandbox = sandbox_value->as_string();
        }

        // 3. Let realm be get a realm from a navigable with target["context"] and sandbox.
        // https://w3c.github.io/webdriver-bidi/#get-a-realm-from-a-navigable
        // 1. Let navigable be the result of trying to get a navigable with navigable id.
        auto* local_navigable = as_if<HTML::LocalNavigable>(navigable);
        if (!local_navigable || !local_navigable->active_document())
            return Error::from_code(ErrorCode::NoSuchFrame, "Browsing context not found"sv);

        // 2. If sandbox is null or is an empty string:
        if (!sandbox.has_value() || sandbox->is_empty()) {
            // 1. Let document be navigable's active document.
            // 2. Let environment settings be the environment settings object whose relevant global object's associated
            //    Document is document.
            // 3. Let realm be environment settings' realm execution context's Realm component.
            return &local_navigable->active_document()->relevant_settings_object();
        }

        // 3. Otherwise: let realm be result of trying to get or create a sandbox realm given sandbox and navigable.
        // FIXME: Implement sandbox realms.
        return Error::from_code(ErrorCode::UnsupportedOperation, "Sandbox realms are not supported"sv);
    }

    // 2. Otherwise:
    if (auto id = target.get_string("realm"sv); id.has_value()) {
        // 1. Assert: target matches the script.RealmTarget production.
        // 2. Let realm id be the value of the realm field of target.
        // 3. Let realm be get a realm given realm id.
        // https://w3c.github.io/webdriver-bidi/#get-a-realm
        // 2. If there is no realm with id realm id return error with error code no such frame
        auto* settings = settings_with_realm_id(navigable, *id);
        if (!settings)
            return no_such_frame();

        // 3. Let realm be the realm with id realm id.
        // 4. Return success with data realm
        return settings;
    }

    return invalid_argument("Parameter 'target' must be a context or realm target"sv);
}

static ErrorOr<bool, Error> get_bool(JsonObject const& params, StringView name)
{
    auto value = params.get(name);
    if (!value.has_value() || !value->is_bool())
        return invalid_argument(MUST(String::formatted("Parameter '{}' must be a boolean", name)));
    return value->as_bool();
}

static ErrorOr<bool, Error> get_optional_bool(JsonObject const& params, StringView name, bool default_value)
{
    if (!params.has(name))
        return default_value;
    return get_bool(params, name);
}

static ErrorOr<String, Error> get_string(JsonObject const& params, StringView name)
{
    auto value = params.get(name);
    if (!value.has_value() || !value->is_string())
        return invalid_argument(MUST(String::formatted("Parameter '{}' must be a string", name)));
    return value->as_string();
}

static ErrorOr<SerializationOptions, Error> get_serialization_options(JsonObject const& params)
{
    // Let serialization options be the value of the serializationOptions field of command parameters, if present, or
    // otherwise a map matching the script.SerializationOptions production with the fields set to their default values.
    if (auto value = params.get("serializationOptions"sv); value.has_value())
        return parse_serialization_options(*value);
    return SerializationOptions {};
}

static ErrorOr<ResultOwnership, Error> get_result_ownership(JsonObject const& params)
{
    // Let result ownership be the value of the resultOwnership field of command parameters, if present, or none
    // otherwise.
    if (auto value = params.get("resultOwnership"sv); value.has_value())
        return parse_result_ownership(*value);
    return ResultOwnership::None;
}

// https://html.spec.whatwg.org/multipage/interaction.html#activation-notification
static void run_activation_notification_steps(HTML::EnvironmentSettingsObject& settings)
{
    // AD-HOC: Notify the window of the realm, the way a user interaction with its document does.
    auto& environment_settings = settings;
    if (auto* window = Bindings::window_from_global_object(environment_settings.global_object()))
        window->notify_about_user_activation();
}

namespace {

// NB: The session keeps an awaited promise and its evaluation alive until it settles or its environment is destroyed.
//     The state of the evaluation is a cell of the Rust bindings, which keeps the promise.
struct PendingEvaluation {
    String environment_id;
    GC::Root<GC::Function<void(Response)>> on_complete;
    GC::Root<GC::Cell> state;
};

}

static OrderedHashMap<u64, PendingEvaluation>& pending_evaluations()
{
    static auto& evaluations = *new OrderedHashMap<u64, PendingEvaluation>;
    return evaluations;
}

static void complete_pending_evaluation(u64 id, Response response)
{
    // NB: Completion may run more script or end the session. Remove this evaluation before calling out.
    auto evaluation = pending_evaluations().take(id);
    if (!evaluation.has_value())
        return;
    evaluation->on_complete->function()(move(response));
}

static void fail_pending_evaluations_matching(StringView message, Function<bool(PendingEvaluation const&)> const& predicate)
{
    Vector<u64> ids;
    for (auto const& entry : pending_evaluations()) {
        if (predicate(entry.value))
            ids.append(entry.key);
    }
    for (auto id : ids)
        complete_pending_evaluation(id, Error::from_code(ErrorCode::UnknownError, message));
}

void fail_pending_evaluations(HTML::EnvironmentSettingsObject& settings)
{
    auto id = realm_id(settings);
    fail_pending_evaluations_matching("The realm was destroyed while awaiting the promise"sv, [&](auto const& evaluation) {
        return evaluation.environment_id == id;
    });
}

void fail_all_pending_evaluations()
{
    fail_pending_evaluations_matching("The session ended while awaiting the promise"sv, [](auto const&) { return true; });
}

// NB: Called by the Rust bindings, in Bindings/Rust/src/webdriver/bidi.rs, which evaluate scripts.
extern "C" {
void web_bidi_evaluate(GC::Function<void(Response)>& on_complete, HTML::EnvironmentSettingsObject&, HTML::ClassicScript&, bool await_promise, RemoteValueSerializationOptions const&, ResultOwnership);
GC::Cell* web_bidi_deserialize_call_function_arguments(Optional<Error>&, HTML::EnvironmentSettingsObject&, ReadonlySpan<JSONNode> params);
void web_bidi_call_function(GC::Function<void(Response)>& on_complete, HTML::EnvironmentSettingsObject&, HTML::ClassicScript&, GC::Cell& arguments, bool await_promise, RemoteValueSerializationOptions const&, ResultOwnership, bool user_activation);
void web_bidi_run_preload_script(HTML::EnvironmentSettingsObject&, HTML::ClassicScript&, ReadonlySpan<JSONNode> arguments);

void web_bidi_complete_command(GC::Function<void(Response)>& on_complete, void* context, JSONCloneSteps);
u64 web_bidi_add_pending_evaluation(HTML::EnvironmentSettingsObject&, GC::Function<void(Response)>& on_complete, GC::Cell& state);
void web_bidi_complete_pending_evaluation(u64 id, void* context, JSONCloneSteps);
void web_bidi_run_activation_notification_steps(HTML::EnvironmentSettingsObject&);
void web_bidi_emit_script_message(ReadonlyBytes channel, void* context, JSONCloneSteps);
}

void web_bidi_complete_command(GC::Function<void(Response)>& on_complete, void* context, JSONCloneSteps steps)
{
    on_complete.function()(json_clone(context, steps));
}

u64 web_bidi_add_pending_evaluation(HTML::EnvironmentSettingsObject& settings, GC::Function<void(Response)>& on_complete, GC::Cell& state)
{
    static u64 s_next_id = 0;
    auto id = ++s_next_id;
    pending_evaluations().set(id, { .environment_id = realm_id(settings), .on_complete = GC::Root { on_complete }, .state = GC::Root { state } });
    return id;
}

void web_bidi_complete_pending_evaluation(u64 id, void* context, JSONCloneSteps steps)
{
    if (!pending_evaluations().contains(id))
        return;

    // NB: The serialization may run script, which may complete the evaluation first.
    auto response = json_clone(context, steps);
    complete_pending_evaluation(id, move(response));
}

void web_bidi_run_activation_notification_steps(HTML::EnvironmentSettingsObject& settings)
{
    run_activation_notification_steps(settings);
}

// https://w3c.github.io/webdriver-bidi/#emit-a-script-message
void web_bidi_emit_script_message(ReadonlyBytes channel, void* context, JSONCloneSteps steps)
{
    if (!is_active() || !is_event_enabled("script.message"sv))
        return;

    // NB: The current realm is the realm of the channel's function.
    auto& current_settings = HTML::current_settings_object();

    // 1. Let environment settings be the environment settings object whose realm execution context's Realm component
    //    is realm.
    auto& environment_settings = current_settings;

    // 2. Let related navigables be the result of get related navigables given environment settings.
    auto* window = Bindings::window_from_global_object(environment_settings.global_object());
    auto navigable = window ? window->associated_document().navigable() : nullptr;
    if (!navigable)
        return;

    // 3. If event is enabled given session, "script.message" and related navigables:
    // NB: The browser process emits the event if some subscription enables it.

    // 1. If channel properties contains "serializationOptions", let serialization options be the value of the
    //    serializationOptions field of channel properties. Otherwise let serialization options be a map matching the
    //    script.SerializationOptions production with the fields set to their default values.
    // 2. Let if channel properties contains "ownership", let ownership type be channel properties["ownership"].
    //    Otherwise let ownership type be "none".
    // 3. Let data be the result of serialize as a remote value given message, serialization options, ownership type, a
    //    new map as serialization internal map and realm.
    // NB: The Rust bindings serialize the message.
    auto data = json_clone(context, steps).release_value();

    // 4. Let source be the get the source with realm.
    auto source = get_the_source(current_settings);

    // 5. Let params be a map matching the script.MessageParameters production, with the channel field set to channel
    //    properties["channel"], the data field set to data, and the source field set to source.
    JsonObject params;
    params.set("channel"sv, String::from_utf8_without_validation(channel));
    params.set("data"sv, move(data));
    params.set("source"sv, move(source));

    // 6. Let body be a map matching the script.Message production, with the params field set to params.
    // 7. Emit an event with session and body.
    emit_event(*navigable, "script.message"_string, move(params));
}

#define TRY_OR_COMPLETE(expression)                                                                  \
    ({                                                                                               \
        /* Ignore -Wshadow to allow nesting the macro. */                                            \
        AK_IGNORE_DIAGNOSTIC("-Wshadow",                                                             \
            auto&& _temporary_result = (expression));                                                \
        static_assert(!::AK::Detail::IsLvalueReference<decltype(_temporary_result.release_value())>, \
            "Do not return a reference from a fallible expression");                                 \
        if (_temporary_result.is_error()) [[unlikely]] {                                             \
            on_complete->function()(_temporary_result.release_error());                              \
            return;                                                                                  \
        }                                                                                            \
        _temporary_result.release_value();                                                           \
    })

// https://w3c.github.io/webdriver-bidi/#command-script-evaluate
void evaluate(HTML::Navigable& navigable, JsonObject const& params, OnCommandComplete on_complete)
{
    auto source = TRY_OR_COMPLETE(get_string(params, "expression"sv));

    // 1. Let realm be the result of trying to get a realm from a target given the value of the target field of command
    //    parameters.
    auto& settings = *TRY_OR_COMPLETE(get_a_realm_from_a_target(navigable, params));

    // 2. Let realm id be realm's realm id.
    // 3. Let environment settings be the environment settings object whose realm execution context's Realm component is
    //    realm.
    auto& environment_settings = settings;

    // 4. Let source be the value of the expression field of command parameters.
    // 5. Let await promise be the value of the awaitPromise field of command parameters.
    auto await_promise = TRY_OR_COMPLETE(get_bool(params, "awaitPromise"sv));

    // 6. Let serialization options be the value of the serializationOptions field of command parameters, if present, or
    //    otherwise a map matching the script.SerializationOptions production with the fields set to their default
    //    values.
    auto serialization_options = TRY_OR_COMPLETE(get_serialization_options(params));

    // 7. Let result ownership be the value of the resultOwnership field of command parameters, if present, or none
    //    otherwise.
    auto result_ownership = TRY_OR_COMPLETE(get_result_ownership(params));

    auto user_activation = TRY_OR_COMPLETE(get_optional_bool(params, "userActivation"sv, false));

    // 8. Let options be the default script fetch options.
    // 9. Let base URL be the API base URL of environment settings.
    auto base_url = environment_settings.api_base_url();

    // 10. Let bypassDisabledScripting be true.
    // 11. Let script be the result of create a classic script with source, environment settings, base URL, options and
    //     bypassDisabledScripting.
    auto script = HTML::ClassicScript::create({}, Utf16String::from_utf8(source), environment_settings, base_url);

    // 12. If command parameters["userActivation"] is true, run activation notification steps.
    if (user_activation)
        run_activation_notification_steps(settings);

    // NB: The Rust bindings run steps 13 to 20, which run the script and complete with the evaluation result.
    web_bidi_evaluate(*on_complete, settings, *script, await_promise, RemoteValueSerializationOptions::from(serialization_options), result_ownership);
}

// https://w3c.github.io/webdriver-bidi/#evaluate-function-body
// NB: Steps 1 to 3, which create the script that the Rust bindings evaluate.
static GC::Ref<HTML::ClassicScript> create_function_body_script(StringView function_declaration, HTML::EnvironmentSettingsObject& environment_settings, URL::URL const& base_url)
{
    // NB: the function declaration is parenthesized and evaluated.

    // 1. Let bypassDisabledScripting be true.
    // 2. Let parenthesized function declaration be concatenate «"(", function declaration, ")"»
    auto parenthesized_function_declaration = Utf16String::formatted("({})", function_declaration);

    // 3. Let function script be the result of create a classic script with parenthesized function declaration,
    //    environment settings, base URL, options and bypassDisabledScripting.
    return HTML::ClassicScript::create({}, parenthesized_function_declaration, environment_settings, base_url);
}

// https://w3c.github.io/webdriver-bidi/#command-script-callFunction
void call_function(HTML::Navigable& navigable, JsonObject const& params, OnCommandComplete on_complete)
{
    auto function_declaration = TRY_OR_COMPLETE(get_string(params, "functionDeclaration"sv));
    auto await_promise = TRY_OR_COMPLETE(get_bool(params, "awaitPromise"sv));

    // 1. Let realm be the result of trying to get a realm from a target given the value of the target field of command
    //    parameters.
    auto& settings = *TRY_OR_COMPLETE(get_a_realm_from_a_target(navigable, params));

    // 2. Let realm id be realm's realm id.
    // 3. Let environment settings be the environment settings object whose realm execution context's Realm component is
    //    realm.
    auto& environment_settings = settings;

    // 4. Let command arguments be the value of the arguments field of command parameters.
    // 5. Let deserialized arguments be an empty list.
    // 6. If command arguments is not null, set deserialized arguments to the result of trying to deserialize arguments
    //    given realm, command arguments and session.
    if (auto command_arguments = params.get("arguments"sv); command_arguments.has_value() && !command_arguments->is_array())
        return on_complete->function()(invalid_argument("Parameter 'arguments' must be a list"sv));

    // 7. Let this parameter be the value of the this field of command parameters.
    // 8. Let this object be null.
    // 9. If this parameter is not null, set this object to the result of trying to deserialize local value given this
    //    parameter, realm and session.
    // NB: The Rust bindings deserialize the arguments and the this object, and keep them in a cell.
    Optional<Error> error;
    GC::Cell* deserialized_arguments = nullptr;
    lend_json_nodes(params, [&](ReadonlySpan<JSONNode> nodes) {
        deserialized_arguments = web_bidi_deserialize_call_function_arguments(error, settings, nodes);
    });
    if (!deserialized_arguments)
        return on_complete->function()(error.release_value());
    GC::Ref arguments = *deserialized_arguments;

    // 10. Let function declaration be the value of the functionDeclaration field of command parameters.
    // 11. Let await promise be the value of the awaitPromise field of command parameters.

    // 12. Let serialization options be the value of the serializationOptions field of command parameters, if present, or
    //     otherwise a map matching the script.SerializationOptions production with the fields set to their default
    //     values.
    auto serialization_options = TRY_OR_COMPLETE(get_serialization_options(params));

    // 13. Let result ownership be the value of the resultOwnership field of command parameters, if present, or none
    //     otherwise.
    auto result_ownership = TRY_OR_COMPLETE(get_result_ownership(params));

    auto user_activation = TRY_OR_COMPLETE(get_optional_bool(params, "userActivation"sv, false));

    // 14. Let base URL be the API base URL of environment settings.
    auto base_url = environment_settings.api_base_url();

    // 15. Let options be the default script fetch options.
    // 16. Let function body evaluation status be the result of evaluate function body with function declaration,
    //     environment settings, base URL, and options.
    auto function_script = create_function_body_script(function_declaration, environment_settings, base_url);

    // NB: The Rust bindings run steps 16 to 28.
    web_bidi_call_function(*on_complete, settings, function_script, arguments, await_promise, RemoteValueSerializationOptions::from(serialization_options), result_ownership, user_activation);
}

// https://w3c.github.io/webdriver-bidi/#command-script-disown
Response disown(HTML::Navigable& navigable, JsonObject const& params)
{
    auto handles = params.get("handles"sv);
    if (!handles.has_value() || !handles->is_array())
        return invalid_argument("Parameter 'handles' must be a list of strings"sv);
    for (auto const& handle : handles->as_array().values()) {
        if (!handle.is_string())
            return invalid_argument("Parameter 'handles' must be a list of strings"sv);
    }

    // 1. Let realm be the result of trying to get a realm from a target given the value of the target field of command
    //    parameters.
    auto& settings = *TRY(get_a_realm_from_a_target(navigable, params));

    // 2. Let handles the value of the handles field of command parameters.
    // 3. For each handle id of handles:
    for (auto const& handle_id : handles->as_array().values()) {
        // 1. Let handle map be realm's handle object map
        // 2. If handle map contains handle id, remove handle id from the handle map.
        remove_handle(settings, handle_id.as_string());
    }

    // 4. Return success with data null.
    return JsonValue {};
}

// https://w3c.github.io/webdriver-bidi/#command-script-getRealms
Response get_realms(HTML::Navigable& navigable, JsonObject const& params)
{
    auto type = params.get_string("type"sv);

    // 1. Let environment settings be a list of all the environment settings objects that have their execution ready flag
    //    set.
    // 2. If command parameters contains context:
    //     1. Let navigable be the result of trying to get a navigable with command parameters["context"].
    //     2. Let document be navigable's active document.
    //     3. Let navigable environment settings be a list.
    //     4. For each settings of environment settings:
    //         1. If any of the following conditions hold:
    //            - The associated Document of settings' relevant global object is document
    //            - The global object specified by settings is a WorkerGlobalScope with document in its owner set
    //            Append settings to navigable environment settings.
    //     5. Set environment settings to navigable environment settings.
    // NB: The browser process asks the process hosting each navigable's active document for the realms of that
    //     document.
    // FIXME: Include the realms of workers.
    GC::RootVector<HTML::EnvironmentSettingsObject*> environment_settings;
    if (auto* local_navigable = as_if<HTML::LocalNavigable>(navigable)) {
        if (auto document = local_navigable->active_document()) {
            auto& settings = document->relevant_settings_object();
            if (settings.execution_ready)
                environment_settings.append(&settings);
        }
    }

    // 3. Let realms be a list.
    JsonArray realms;

    // 4. For each settings of environment settings:
    for (auto* settings : environment_settings) {
        // 1. Let realm info be the result of get the realm info given settings.
        auto realm_info = get_the_realm_info(*settings);

        // 2. If command parameters contains type and realm info["type"] is not equal to command parameters["type"] then
        //    continue.
        if (type.has_value() && realm_info.has_value() && realm_info->get_string("type"sv) != *type)
            continue;

        // 3. If realm info is not null, append realm info to realms.
        if (realm_info.has_value())
            realms.must_append(realm_info.release_value());
    }

    // 5. Let body be a map matching the script.GetRealmsResult production, with the realms field set to realms.
    JsonObject body;
    body.set("realms"sv, move(realms));

    // 6. Return success with data body.
    return JsonValue { move(body) };
}

// https://w3c.github.io/webdriver-bidi/#run-webdriver-bidi-preload-scripts
void run_webdriver_bidi_preload_scripts(HTML::EnvironmentSettingsObject& environment_settings)
{
    // NB: The preload scripts may spin the event loop, which may replace the session state, so they are copied.
    auto preload_scripts = session_state().preload_scripts;
    if (preload_scripts.is_empty())
        return;

    // 1. Let document be environment settings' relevant global object's associated Document.
    auto* window = Bindings::window_from_global_object(environment_settings.global_object());
    if (!window)
        return;
    auto& document = window->associated_document();

    // 2. Let navigable be document's navigable.
    auto navigable = document.navigable();
    if (!navigable)
        return;

    // 3. Let user context be navigable's associated user context.
    // 4. Let user context id be user context's user context id.
    auto user_context_id = DEFAULT_USER_CONTEXT_ID;

    // 5. For each session in active BiDi sessions:
    //     1. For each preload script in session's preload script map's values:
    for (auto const& preload_script : preload_scripts) {
        // 1. If preload script's user contexts's size is not zero:
        //     1. If preload script's user contexts does not contain user context id, continue.
        if (!preload_script.user_contexts.is_empty() && !preload_script.user_contexts.contains_slow(user_context_id))
            continue;

        // 2. If preload script's contexts is not null:
        if (preload_script.contexts.has_value()) {
            // 1. Let navigable id be navigable’s top-level traversable's id.
            auto top_level_traversable_id = navigable_id(*navigable->top_level_traversable());

            // 2. If preload script's contexts does not contain navigable id, continue.
            if (!preload_script.contexts->contains_slow(top_level_traversable_id))
                continue;
        }

        // 3. If preload script's sandbox is not null, let realm be get or create a sandbox realm with preload script's
        //    sandbox and navigable. Otherwise let realm be environment settings' realm execution context's Realm
        //    component.
        // FIXME: Implement sandbox realms.
        if (preload_script.sandbox.has_value())
            continue;

        // NB: The Rust bindings run steps 4 to 7 and 11 to 18, given the script that steps 8 to 11 create.
        // 8. Let base URL be the API base URL of environment settings.
        auto base_url = environment_settings.api_base_url();

        // 9. Let options be the default script fetch options.
        // 10. Let function declaration be preload script's function declaration.
        // 11. Let function body evaluation status be the result of evaluate function body with function declaration,
        //     environment settings, base URL, and options.
        auto function_script = create_function_body_script(preload_script.function_declaration, environment_settings, base_url);

        lend_json_nodes(preload_script.arguments, [&](ReadonlySpan<JSONNode> arguments) {
            web_bidi_run_preload_script(environment_settings, function_script, arguments);
        });
    }
}

}
