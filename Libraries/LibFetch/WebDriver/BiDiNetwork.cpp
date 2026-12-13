/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Base64.h>
#include <AK/GenericLexer.h>
#include <AK/StringBuilder.h>
#include <LibFetch/Fetch/Engine/NetworkConfiguration.h>
#include <LibFetch/WebDriver/BiDiNetwork.h>
#include <LibHTTP/HeaderList.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/MIME.h>
#include <LibWebCommon/Fetch/Infrastructure/URL.h>
#include <LibWebCommon/HighResolutionTime/Clocks.h>
#include <LibWebCommon/WebDriver/Network.h>

namespace Web::WebDriver::BiDi {

StringView network_phase_name(Fetch::Engine::NetworkPhase phase)
{
    switch (phase) {
    case Fetch::Engine::NetworkPhase::BeforeRequestSent:
        return "beforeRequestSent"sv;
    case Fetch::Engine::NetworkPhase::ResponseStarted:
        return "responseStarted"sv;
    case Fetch::Engine::NetworkPhase::AuthRequired:
        return "authRequired"sv;
    }
    VERIFY_NOT_REACHED();
}

static RefPtr<Fetch::Engine::NetworkConfiguration const> network_configuration(BiDiSessionState const& state)
{
    if (!state.is_active)
        return nullptr;
    if (state.network_default_headers.is_empty() && state.network_user_context_headers.is_empty() && state.network_navigable_headers.is_empty() && state.network_default_cache_behavior == "default"sv && state.network_navigable_cache_behavior.is_empty())
        return nullptr;

    auto configuration = make_ref_counted<Fetch::Engine::NetworkConfiguration>();
    configuration->bypass_cache_by_default = state.network_default_cache_behavior == "bypass"sv;
    for (auto const& [traversable, behavior] : state.network_navigable_cache_behavior)
        configuration->bypass_cache_by_traversable.set(traversable, behavior == "bypass"sv);
    configuration->default_headers = state.network_default_headers;
    if (auto headers = state.network_user_context_headers.get("default"_string); headers.has_value())
        configuration->default_user_context_headers = *headers;
    configuration->traversable_headers = state.network_navigable_headers;
    return configuration;
}

bool network_events_enabled(BiDiSessionState const& state)
{
    return state.is_active && any_of(state.enabled_events, [](auto const& name) { return name.starts_with_bytes("network."sv); });
}

void update_network_activity_observers(Fetch::Engine::NetworkActivityObservers& observers, BiDiSessionState const& state)
{
    auto events_enabled = network_events_enabled(state);

    Vector<Fetch::Engine::NetworkPhase, 3> intercepted_phases;
    if (events_enabled) {
        for (auto phase : { Fetch::Engine::NetworkPhase::BeforeRequestSent, Fetch::Engine::NetworkPhase::ResponseStarted, Fetch::Engine::NetworkPhase::AuthRequired }) {
            auto name = network_phase_name(phase);
            auto has_intercept = any_of(state.network_intercepts, [&](auto const& intercept) { return intercept.phases.contains_slow(name); });
            if (has_intercept && state.enabled_events.contains_slow(MUST(String::formatted("network.{}", name))))
                intercepted_phases.append(phase);
        }
    }

    observers.set_fetch_observation(events_enabled, intercepted_phases);
    observers.set_network_configuration(network_configuration(state));
}

NonnullRefPtr<Fetch::Infrastructure::FetchTimingInfo> timing_info_of(Fetch::Engine::Event::ObservedRequest const& request)
{
    auto timing_info = Fetch::Infrastructure::FetchTimingInfo::create(request.timing_seed);
    if (request.network_phases.has_value())
        timing_info->set_network_phases(*request.network_phases);
    return timing_info;
}

double end_time_of(Fetch::Infrastructure::FetchControlBlock& control_block, Fetch::Engine::Event::FetchNetworkActivity const& activity)
{
    auto is_completion = activity.activity.has<Fetch::Engine::Event::FetchNetworkActivity::ResponseCompleted>();
    // NB: The control block holds the end time of the fetch's own request.
    if (activity.cors_preflight_id.has_value())
        return is_completion ? HighResolutionTime::unsafe_shared_current_time() : 0;

    // NB: A response's completion sets the end time of a fetch that has none yet.
    if (is_completion && control_block.end_time() == 0)
        control_block.set_end_time(HighResolutionTime::unsafe_shared_current_time());
    return control_block.end_time();
}

// https://w3c.github.io/webdriver-bidi/#get-the-network-intercepts
JsonArray get_the_network_intercepts(BiDiSessionState const& state, StringView phase, String const& top_level_navigable_id, URL::URL const& url)
{
    JsonArray intercepts;
    auto event_name = MUST(String::formatted("network.{}", phase));
    if (state.network_intercepts.is_empty() || !state.enabled_events.contains_slow(event_name))
        return intercepts;
    auto scope = state.enabled_event_contexts.find(event_name);
    if (scope == state.enabled_event_contexts.end() || (scope->value.has_value() && !scope->value->contains_slow(top_level_navigable_id)))
        return intercepts;

    // 5. For each intercept id → intercept of session intercepts:
    for (auto const& intercept : state.network_intercepts) {
        if (intercept.browsing_contexts.has_value() && !intercept.browsing_contexts->contains_slow(top_level_navigable_id))
            continue;
        if (!intercept.phases.contains_slow(phase))
            continue;
        if (intercept.url_patterns.is_empty() || any_of(intercept.url_patterns, [&](auto const& pattern) { return pattern.matches(url); }))
            MUST(intercepts.append(intercept.id));
    }
    return intercepts;
}

// https://w3c.github.io/webdriver-bidi/#serialize-protocol-bytes
static JsonObject serialize_protocol_bytes(StringView bytes)
{
    JsonObject result;
    if (auto string = String::from_utf8(bytes); !string.is_error()) {
        result.set("type"sv, "string"sv);
        result.set("value"sv, string.release_value());
    } else {
        result.set("type"sv, "base64"sv);
        result.set("value"sv, MUST(encode_base64(bytes.bytes())));
    }
    return result;
}

// https://w3c.github.io/webdriver-bidi/#serialize-header
static JsonArray serialize_headers(HTTP::HeaderList const& headers)
{
    JsonArray result;
    for (auto const& header : headers) {
        JsonObject entry;
        // 1. Let name be the result of UTF-8 decode with name bytes.
        entry.set("name"sv, String::from_utf8_with_replacement_character(header.name.view()));
        // 2. Let value be serialize protocol bytes with value bytes.
        entry.set("value"sv, serialize_protocol_bytes(header.value));
        MUST(result.append(move(entry)));
    }
    return result;
}

static u64 headers_size(HTTP::HeaderList const& headers)
{
    u64 size = 2;
    for (auto const& header : headers)
        size += header.name.length() + header.value.length() + 4;
    return size;
}

// https://w3c.github.io/webdriver-bidi/#get-the-fetch-timings
JsonObject get_the_fetch_timings(Fetch::Infrastructure::FetchTimingInfo const& timings, double end_time, Optional<double> time_origin, double epoch_origin)
{
    JsonObject result;
    result.set("timeOrigin"sv, epoch_origin);
    auto convert = [&](double time) {
        if (!time_origin.has_value() || time == 0)
            return 0.0;
        return HighResolutionTime::coarsen_time(time) - *time_origin;
    };
    auto connection = timings.final_connection_timing_info().value_or(Fetch::Infrastructure::ConnectionTimingInfo {});
    result.set("requestTime"sv, convert(timings.start_time()));
    result.set("redirectStart"sv, convert(timings.redirect_start_time()));
    result.set("redirectEnd"sv, convert(timings.redirect_end_time()));
    result.set("fetchStart"sv, convert(timings.post_redirect_start_time()));
    result.set("dnsStart"sv, convert(connection.domain_lookup_start_time));
    result.set("dnsEnd"sv, convert(connection.domain_lookup_end_time));
    result.set("connectStart"sv, convert(connection.connection_start_time));
    result.set("connectEnd"sv, convert(connection.connection_end_time));
    result.set("tlsStart"sv, convert(connection.secure_connection_start_time));
    result.set("requestStart"sv, convert(timings.final_network_request_start_time()));
    result.set("responseStart"sv, convert(timings.final_network_response_start_time()));
    result.set("responseEnd"sv, convert(end_time));
    return result;
}

JsonObject get_the_fetch_timings(Fetch::Engine::Event::ObservedRequest const& request, Fetch::Infrastructure::FetchTimingInfo const& timings, double end_time)
{
    return get_the_fetch_timings(timings, end_time, request.time_origin, request.time_origin_timestamp.value_or(0));
}

// https://w3c.github.io/webdriver-bidi/#get-the-request-data
JsonObject get_the_request_data(String const& request_id, Fetch::Engine::Event::ObservedRequest const& request, Fetch::Infrastructure::FetchTimingInfo const& timings, double end_time)
{
    JsonObject result;
    result.set("request"sv, request_id);
    result.set("url"sv, request.url.serialize());
    result.set("method"sv, String::from_utf8_with_replacement_character(request.method));
    // NB: RequestServer sends one field per name, combining repeated values in order.
    auto request_headers = HTTP::HeaderList::create(request.headers);
    auto headers = HTTP::HeaderList::create();
    for (auto const& header : *request_headers) {
        if (!headers->contains(header.name))
            headers->append({ header.name, request_headers->get(header.name).release_value() });
    }
    result.set("headers"sv, serialize_headers(headers));
    // FIXME: Include the cookies attached by RequestServer.
    result.set("cookies"sv, JsonArray {});
    result.set("headersSize"sv, headers_size(headers));
    result.set("bodySize"sv, request.body_size.has_value() ? JsonValue(*request.body_size) : JsonValue {});
    result.set("destination"sv, request.destination);
    result.set("initiatorType"sv, request.initiator_type.has_value() ? JsonValue(*request.initiator_type) : JsonValue {});
    result.set("timings"sv, get_the_fetch_timings(request, timings, end_time));
    return result;
}

// https://w3c.github.io/webdriver-bidi/#extract-challenges
static JsonArray extract_challenges(Fetch::Engine::Event::ObservedResponse const& response)
{
    JsonArray challenges;
    auto header_name = response.status == 407 ? "Proxy-Authenticate"sv : "WWW-Authenticate"sv;
    for (auto const& header : response.headers) {
        if (!header.name.equals_ignoring_ascii_case(header_name))
            continue;
        GenericLexer lexer(header.value.view());
        Optional<JsonObject> challenge;
        while (!lexer.is_eof()) {
            lexer.ignore_while([](char ch) { return ch == ' ' || ch == '\t' || ch == ','; });
            auto name = lexer.consume_while([](char ch) { return HTTP::is_header_name({ &ch, 1 }); });
            lexer.ignore_while([](char ch) { return ch == ' ' || ch == '\t'; });
            if (name.is_empty()) {
                if (!lexer.is_eof())
                    lexer.ignore();
                continue;
            }
            if (!lexer.consume_specific('=')) {
                if (challenge.has_value())
                    MUST(challenges.append(challenge.release_value()));
                challenge = JsonObject {};
                challenge->set("scheme"sv, MUST(String::from_utf8(name)));
                challenge->set("realm"sv, ""sv);
                continue;
            }
            lexer.ignore_while([](char ch) { return ch == ' ' || ch == '\t'; });
            StringBuilder value;
            if (lexer.consume_specific('"')) {
                while (!lexer.is_eof() && lexer.peek() != '"') {
                    if (lexer.consume_specific('\\') && lexer.is_eof())
                        break;
                    value.append(lexer.consume());
                }
                lexer.consume_specific('"');
            } else {
                value.append(lexer.consume_until([](char ch) { return ch == ',' || ch == ' ' || ch == '\t'; }));
            }
            if (challenge.has_value() && name.equals_ignoring_ascii_case("realm"sv))
                challenge->set("realm"sv, String::from_utf8_with_replacement_character(value.string_view()));
        }
        if (challenge.has_value())
            MUST(challenges.append(challenge.release_value()));
    }
    return challenges;
}

// https://w3c.github.io/webdriver-bidi/#get-the-response-data
JsonObject get_the_response_data(Fetch::Engine::Event::ObservedResponse const& response, Fetch::Infrastructure::FetchTimingInfo const& timings)
{
    JsonObject result;
    auto const& url = response.url;
    result.set("url"sv, url.has_value() ? url->serialize() : String {});
    ByteString protocol;
    if (timings.final_connection_timing_info().has_value())
        protocol = timings.final_connection_timing_info()->alpn_negotiated_protocol;
    if (protocol.is_empty())
        protocol = response.protocol;
    if (protocol.is_empty())
        protocol = url.has_value() ? url->scheme().to_byte_string() : ByteString {};
    if (protocol == "http/2"sv)
        protocol = "h2"sv;
    else if (protocol == "http/3"sv)
        protocol = "h3"sv;
    result.set("protocol"sv, String::from_utf8_with_replacement_character(protocol));
    result.set("status"sv, response.status);
    // INTEROP: Data URL responses have an "OK" status text in Chromium and Firefox.
    auto status_text = response.status_message;
    if (status_text.is_empty() && url.has_value() && url->scheme() == "data"sv)
        status_text = "OK"sv;
    result.set("statusText"sv, String::from_utf8_with_replacement_character(status_text.view()));
    result.set("fromCache"sv, response.from_cache);
    auto headers = HTTP::HeaderList::create(response.headers);
    result.set("headers"sv, serialize_headers(headers));
    auto mime_type = Fetch::Infrastructure::extract_mime_type(headers);
    result.set("mimeType"sv, mime_type.has_value() ? mime_type->essence() : String {});
    auto header_size = headers_size(headers);
    result.set("bytesReceived"sv, response.encoded_body_size + header_size);
    result.set("headersSize"sv, header_size);
    result.set("bodySize"sv, response.encoded_body_size);
    JsonObject content;
    content.set("size"sv, response.decoded_body_size);
    result.set("content"sv, move(content));
    if (response.status == 401 || response.status == 407)
        result.set("authChallenges"sv, extract_challenges(response));
    return result;
}

static Error command_does_not_apply_to_the_blocked_phase()
{
    return Error::from_code(ErrorCode::InvalidArgument, "Command does not apply to the blocked phase"sv);
}

static ByteString basic_authorization(JsonObject const& credentials)
{
    auto payload = MUST(String::formatted("{}:{}", *credentials.get_string("username"sv), *credentials.get_string("password"sv)));
    return ByteString::formatted("Basic {}", MUST(encode_base64(payload.bytes())));
}

static Fetch::Engine::ModifyResponse modify_response(Network::InterceptionOverrides& overrides)
{
    return {
        .status = overrides.status.map([](u64 status) { return static_cast<u16>(status); }),
        .reason = move(overrides.reason),
        .headers = move(overrides.headers),
        .set_cookie_values = move(overrides.set_cookie_values),
    };
}

// https://w3c.github.io/webdriver-bidi/#command-network-continueRequest
static ErrorOr<Fetch::Engine::NetworkDecision, Error> continue_request(JsonObject const& command_parameters, Fetch::Engine::NetworkPhase phase)
{
    // 5. If phase is not "beforeRequestSent", then return error with error code invalid argument.
    if (phase != Fetch::Engine::NetworkPhase::BeforeRequestSent)
        return command_does_not_apply_to_the_blocked_phase();

    // NB: The fetch applies the url, method, headers, cookies and body of steps 6 to 10 when it resumes.
    auto overrides = TRY(Network::deserialize_interception_overrides("network.continueRequest"sv, command_parameters));

    // AD-HOC: The intercepted request goes on to HTTP-network fetch, so it keeps an HTTP(S) URL.
    if (overrides.url.has_value() && !Fetch::Infrastructure::is_http_or_https_scheme(overrides.url->scheme()))
        return Error::from_code(ErrorCode::InvalidArgument, "An intercepted HTTP request requires an HTTP(S) URL"sv);

    // 11. Resume with "continue request", request id, and (null, "incomplete").
    if (!command_parameters.has("url"sv) && !command_parameters.has("method"sv) && !command_parameters.has("headers"sv) && !command_parameters.has("body"sv) && !command_parameters.has("cookies"sv))
        return Fetch::Engine::ContinueFetch {};
    return Fetch::Engine::ModifyRequest { move(overrides.url), move(overrides.method), move(overrides.headers), move(overrides.cookie_header), move(overrides.body) };
}

// https://w3c.github.io/webdriver-bidi/#update-the-response
static ErrorOr<Network::InterceptionOverrides, Error> update_the_response(StringView command, JsonObject const& command_parameters, Fetch::Engine::NetworkPhase phase)
{
    // 5. If phase is "beforeRequestSent" and command is "continueResponse", return error with error code
    //    "invalid argument".
    if (phase == Fetch::Engine::NetworkPhase::BeforeRequestSent && command == "continueResponse"sv)
        return command_does_not_apply_to_the_blocked_phase();

    // NB: The fetch applies the status, status message, headers and cookies of steps 7 to 10 when it resumes.
    return Network::deserialize_interception_overrides(MUST(String::formatted("network.{}", command)), command_parameters);
}

// https://w3c.github.io/webdriver-bidi/#command-network-continueResponse
static ErrorOr<Fetch::Engine::NetworkDecision, Error> continue_response(JsonObject const& command_parameters, Fetch::Engine::NetworkPhase phase)
{
    // 2. Let response be the result of trying to update the response with session, "continueResponse" and command
    //    parameters.
    auto overrides = TRY(update_the_response("continueResponse"sv, command_parameters, phase));
    auto response = modify_response(overrides);

    // 3. Resume with "continue request", request id, and (response, "incomplete").
    // NB: Step 11 of update the response sets the response's authentication credentials, which only a response that
    //     asked for authentication uses.
    if (auto credentials = command_parameters.get_object("credentials"sv); credentials.has_value() && phase == Fetch::Engine::NetworkPhase::AuthRequired)
        return Fetch::Engine::Authenticate { basic_authorization(*credentials), move(response) };
    return response;
}

// https://w3c.github.io/webdriver-bidi/#command-network-continueWithAuth
static ErrorOr<Fetch::Engine::NetworkDecision, Error> continue_with_auth(JsonObject const& command_parameters, Fetch::Engine::NetworkPhase phase)
{
    // 5. If phase is not "authRequired", then return error with error code invalid argument.
    if (phase != Fetch::Engine::NetworkPhase::AuthRequired)
        return command_does_not_apply_to_the_blocked_phase();

    auto action = command_parameters.get_string("action"sv);

    // 6. If command parameters "action" is "cancel", set response's authentication credentials to "cancelled".
    if (action == "cancel"sv)
        return Fetch::Engine::CancelAuthentication {};

    // 7. If command parameters "action" is "provideCredentials":
    if (action == "provideCredentials"sv) {
        // 1. Let credentials be command parameters["credentials"].
        auto credentials = command_parameters.get_object("credentials"sv).release_value();

        // 2. Assert: credentials["type"] is "password".
        VERIFY(credentials.get_string("type"sv) == "password"sv);

        // 3. Set response's authentication credentials to (credentials["username"], credentials["password"])
        return Fetch::Engine::Authenticate { basic_authorization(credentials), {} };
    }

    // 8. Resume with "continue request", request id, and (response, "incomplete").
    return Fetch::Engine::ContinueFetch {};
}

// https://w3c.github.io/webdriver-bidi/#command-network-failRequest
static ErrorOr<Fetch::Engine::NetworkDecision, Error> fail_request(Fetch::Engine::NetworkPhase phase)
{
    // 5. If phase is "authRequired", then return error with error code invalid argument.
    if (phase == Fetch::Engine::NetworkPhase::AuthRequired)
        return command_does_not_apply_to_the_blocked_phase();

    // 6. Let response be a new network error.
    // 7. Resume with "continue request", request id, and (response, "complete").
    return Fetch::Engine::FailFetch {};
}

// https://w3c.github.io/webdriver-bidi/#command-network-provideResponse
static ErrorOr<Fetch::Engine::NetworkDecision, Error> provide_response(JsonObject const& command_parameters, Fetch::Engine::NetworkPhase phase)
{
    // 2. Let response be the result of trying to update the response with session, "provideResponse", and command
    //    parameters.
    auto overrides = TRY(update_the_response("provideResponse"sv, command_parameters, phase));
    auto response = modify_response(overrides);

    // 3. If command parameters contains "body":
    //     1. Let body be deserialize protocol bytes with command parameters["body"].
    //     2. Set response's body to body as a body.
    // 4. Resume with "continue request", request id, and (response,"complete").
    return Fetch::Engine::ProvideResponse { move(response), move(overrides.body) };
}

ErrorOr<Fetch::Engine::NetworkDecision, Error> network_decision_for_command(StringView method, JsonObject const& params, Fetch::Engine::NetworkPhase blocked_phase)
{
    if (method == "network.continueRequest"sv)
        return continue_request(params, blocked_phase);
    if (method == "network.continueResponse"sv)
        return continue_response(params, blocked_phase);
    if (method == "network.continueWithAuth"sv)
        return continue_with_auth(params, blocked_phase);
    if (method == "network.failRequest"sv)
        return fail_request(blocked_phase);
    if (method == "network.provideResponse"sv)
        return provide_response(params, blocked_phase);
    VERIFY_NOT_REACHED();
}

}
