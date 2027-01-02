/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/GenericShorthands.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/WeakPtr.h>
#include <LibCore/BrowserVersion.h>
#include <LibCore/Version.h>
#include <LibDevTools/DevToolsDelegate.h>
#include <LibDevTools/DevToolsHost.h>
#include <LibRequests/ALPNHttpVersion.h>
#include <LibTextCodec/Decoder.h>
#include <LibURL/URL.h>
#include <LibWebCommon/Loader/UserAgent.h>
#include <LibWebCommon/WebView/Attribute.h>
#include <LibWebCommon/WebView/ConsoleOutput.h>
#include <math.h>

namespace DevTools {

using namespace WebView;

using StorageChange = DevToolsDelegate::StorageChange;
using NodePickerEvent = DevToolsDelegate::NodePickerEvent;
using CompositorLayersOptions = DevToolsDelegate::CompositorLayersOptions;

// The names that the enumerators have in JSON, in their order.
template<typename T>
static constexpr Array<StringView, 0> names;
template<>
constexpr Array names<DebuggerPauseReason> = { "breakpoint"sv, "breakpointConditionThrown"sv, "debuggerStatement"sv, "entry"sv, "exception"sv, "resumeLimit"sv };
template<>
constexpr Array names<DebuggerResumeMode> = { "continue"sv, "stepInto"sv, "stepOut"sv, "stepOver"sv };
template<>
constexpr Array names<DebuggerBlackboxingOperation> = { "blackbox"sv, "unblackbox"sv };
template<>
constexpr Array names<DebuggerValueType> = { "undefined"sv, "null"sv, "boolean"sv, "number"sv, "string"sv, "bigInt"sv, "object"sv, "uninitialized"sv };
template<>
constexpr Array names<DebuggerObjectScope> = { "pause"sv, "console"sv };
template<>
constexpr Array names<DebuggerEnvironmentType> = { "block"sv, "function"sv, "object"sv };
template<>
constexpr Array names<ConsoleLogLevel> = { "assert"sv, "count"sv, "countReset"sv, "debug"sv, "dir"sv, "dirxml"sv, "error"sv, "group"sv, "groupCollapsed"sv, "info"sv, "log"sv, "timeEnd"sv, "timeLog"sv, "table"sv, "trace"sv, "warn"sv };
template<>
constexpr Array names<ConsoleLogType> = { "consoleAPI"sv, "logPoint"sv, "logPointError"sv };
template<>
constexpr Array names<DOMNodeProperties::Type> = { "appliedStyleRules"sv, "computedStyle"sv, "layout"sv, "usedFonts"sv };
template<>
constexpr Array names<StorageChange::Type> = { "added"sv, "changed"sv, "deleted"sv, "cleared"sv };
template<>
constexpr Array names<NodePickerEvent::Type> = { "hovered"sv, "picked"sv, "previewed"sv, "canceled"sv };
template<>
constexpr Array names<Requests::CacheState> = { "notCached"sv, "local"sv, "validated"sv };
template<>
constexpr Array names<Web::Fetch::Infrastructure::RequestPriority> = { "high"sv, "low"sv, "auto"sv };
template<>
constexpr Array names<Web::StorageAPI::StorageEndpointType> = { "caches"sv, "indexedDB"sv, "localStorage"sv, "serviceWorkerRegistrations"sv, "sessionStorage"sv, "mediaDeviceIdSalt"sv };
template<>
constexpr Array names<Web::CSS::StyleSheetIdentifier::Type> = { "StyleElement"sv, "LinkElement"sv, "ImportRule"sv, "UserAgent"sv, "UserStyle"sv };
template<>
constexpr Array names<HTTP::Cookie::SameSite> = { "Default"sv, "None"sv, "Strict"sv, "Lax"sv };

template<>
constexpr Array names<Web::CompositorLayerNodeKind> = { "spatial"sv, "effect"sv, "canvas"sv, "video"sv, "nestedContext"sv };
template<>
constexpr Array names<Compositing::CompositorLayerKind> = { "painted"sv, "canvas"sv, "video"sv, "image"sv, "nestedContext"sv, "caret"sv, "scrollBar"sv };
template<>
constexpr Array names<Compositing::CompositorRasterSpaceAnchor> = { "viewport"sv, "document"sv, "scroller"sv, "stickyBox"sv, "animatedTransform"sv, "plane"sv };
template<>
constexpr Array names<Compositing::CompositorLayerPresenter> = { "frame"sv, "windowServer"sv, "precompositedEffect"sv };

template<typename T>
concept NamedEnum = IsEnum<T> && names<T>.size() > 0;

template<typename T>
constexpr bool is_vector = false;
template<typename T>
constexpr bool is_vector<Vector<T>> = true;

// What the client of Firefox names these by. It shows any other number as "Blocked", and nothing for 0.
static u32 blocked_reason(Requests::NetworkError network_error)
{
    switch (network_error) {
    case Requests::NetworkError::BlockedAsMixedContent:
        return 3001;
    case Requests::NetworkError::BlockedByContentSecurityPolicy:
        return 4000;
    case Requests::NetworkError::BlockedByContentBlocker:
        return 4003;
    case Requests::NetworkError::BlockedPort:
    case Requests::NetworkError::BlockedByIntegrityPolicy:
        return 1;
    default:
        return 0;
    }
}

// NB: These are in classes so that each overload can use all others, in whatever order they come.
struct ToJSON {
    // The object that has the values, each of which comes after its name.
    template<typename... NamesAndValues>
    static JsonValue object(NamesAndValues&&... names_and_values)
    {
        JsonObject object;
        set(object, forward<NamesAndValues>(names_and_values)...);
        return object;
    }

    template<typename Value, typename... Rest>
    static void set(JsonObject& object, StringView name, Value&& value, Rest&&... rest)
    {
        object.set(name, from(forward<Value>(value)));
        if constexpr (sizeof...(rest) > 0)
            set(object, forward<Rest>(rest)...);
    }

    static JsonValue from(JsonValue value) { return value; }
    static JsonValue from(JsonObject object) { return object; }
    static JsonValue from(JsonArray array) { return array; }
    static JsonValue from(StringView string) { return string; }
    static JsonValue from(String const& string) { return string; }
    static JsonValue from(ByteString const& bytes) { return TextCodec::isomorphic_decode(bytes); }
    static JsonValue from(Utf16String const& string) { return string.to_well_formed_utf8(); }
    static JsonValue from(Utf16FlyString const& string) { return string.to_utf16_string().to_well_formed_utf8(); }
    static JsonValue from(URL::URL const& url) { return url.to_string(); }
    static JsonValue from(UnixDateTime time) { return time.nanoseconds_since_epoch(); }
    static JsonValue from(Web::UniqueNodeID id) { return id.value(); }
    static JsonValue from(Integral auto value) { return value; }
    static JsonValue from(float value) { return isfinite(value) ? static_cast<double>(value) : 0.0; }
    static JsonValue from(Gfx::IntPoint point) { return object("x"sv, point.x(), "y"sv, point.y()); }
    static JsonValue from(Gfx::IntSize size) { return object("width"sv, size.width(), "height"sv, size.height()); }
    static JsonValue from(Gfx::IntRect const& rect) { return object("x"sv, rect.x(), "y"sv, rect.y(), "width"sv, rect.width(), "height"sv, rect.height()); }

    template<NamedEnum T>
    static JsonValue from(T value)
    {
        // NB: The process of a page can send any number.
        auto index = static_cast<size_t>(to_underlying(value));
        return index < names<T>.size() ? names<T>[index] : StringView {};
    }

    template<typename T>
    static JsonValue from(Optional<T> const& value)
    {
        return value.has_value() ? from(*value) : JsonValue {};
    }

    template<typename T>
    static JsonValue from(Vector<T> const& values)
    {
        JsonArray array;
        for (auto const& value : values)
            array.must_append(from(value));
        return array;
    }

    static JsonValue from(TabDescription const& it) { return object("id"sv, it.id, "title"sv, it.title, "url"sv, it.url); }
    static JsonValue from(CSSProperty const& it) { return object("name"sv, it.name, "isInherited"sv, it.is_inherited); }

    static JsonValue from(HTTP::Cookie::Cookie const& it)
    {
        return object("name"sv, it.name, "value"sv, it.value, "sameSite"sv, it.same_site, "creationTime"sv, it.creation_time,
            "lastAccessTime"sv, it.last_access_time, "expiryTime"sv, it.expiry_time, "domain"sv, it.domain, "path"sv, it.path,
            "secure"sv, it.secure, "httpOnly"sv, it.http_only, "hostOnly"sv, it.host_only, "persistent"sv, it.persistent,
            "partitionKey"sv, it.partition_key);
    }

    static JsonValue from(DevToolsDelegate::StorageItem const& it) { return object("name"sv, it.name, "value"sv, it.value); }
    static JsonValue from(StorageChange const& it) { return object("endpoint"sv, it.storage_endpoint, "host"sv, it.host, "type"sv, it.type, "key"sv, it.key); }

    static JsonValue from(DOMNodeProperties it) { return move(it.properties); }
    static JsonValue from(NodePickerEvent const& it) { return object("type"sv, it.type, "nodeId"sv, it.node_id); }
    static JsonValue from(DevToolsDelegate::PointPickerEvent const& it) { return object("type"sv, it.type, "position"sv, it.position); }

    static JsonValue from(Web::CompositorLayerNodeOwner const& it)
    {
        return object("description"sv, it.description, "element"sv, it.element, "domNodeId"sv, it.dom_node_id);
    }

    static JsonValue from(Compositing::CompositorLayerNodeDescription const& it)
    {
        return object("kind"sv, it.node.kind, "id"sv, it.node.id, "owner"sv, it.owner);
    }

    static JsonValue from(Compositing::CompositorRoundedClipDescription const& it) { return object("rect"sv, it.rect, "cornerRadii"sv, it.corner_radii); }

    static JsonValue from(Compositing::CompositorLayerTileDescription const& it)
    {
        return object("column"sv, it.column, "row"sv, it.row, "rect"sv, it.held_rect, "isOneColor"sv, it.is_one_color,
            "rasterCount"sv, it.raster_count, "lastRasterCause"sv, it.last_raster_cause);
    }

    static JsonValue from(Compositing::CompositorEffectGroupDescription const& it)
    {
        return object("id"sv, it.id, "parent"sv, it.parent, "opacity"sv, it.opacity, "blendMode"sv, it.blend_mode, "hasFilter"sv, it.has_filter,
            "hasBackdropFilter"sv, it.has_backdrop_filter, "hasMask"sv, it.has_mask, "isIsolated"sv, it.is_isolated,
            "isAnimated"sv, it.is_animated, "isPrecomposited"sv, it.is_precomposited, "clip"sv, it.clip,
            "roundedClips"sv, it.rounded_clips, "owner"sv, it.owner);
    }

    static JsonValue from(Compositing::CompositorTileHighlightDescription const& it) { return object("name"sv, it.raster_cause, "color"sv, it.rgb); }

    static JsonValue from(Compositing::CompositorLayerDescription const& it)
    {
        return object("id"sv, it.id, "kind"sv, it.kind, "name"sv, it.name, "rasterSpace"sv, it.raster_space,
            "color"sv, it.rgb_of_outline, "hidden"sv, it.hidden, "nodes"sv, it.nodes,
            "effectGroup"sv, it.effect_group, "anchor"sv, it.raster_space_anchor, "anchorNode"sv, it.raster_space_anchor_node_index,
            "presenter"sv, it.presenter, "whyNotWindowServer"sv, it.why_window_server_does_not_show_it, "isBase"sv, it.is_base,
            "isAnimated"sv, it.is_animated, "reach"sv, it.reach, "bounds"sv, it.bounds, "matrix"sv, it.matrix,
            "visibleRect"sv, it.visible_rect_in_viewport, "clip"sv, it.composite_clip, "roundedClips"sv, it.rounded_composite_clips,
            "tileCount"sv, it.tile_count, "oneColorTileCount"sv, it.one_color_tile_count, "memory"sv, it.memory,
            "rasterCounts"sv, it.raster_counts_since_reset, "tiles"sv, it.tiles);
    }

    static JsonValue from(Compositing::CompositorLayersDescription const& it)
    {
        return object("layers"sv, it.layers, "groups"sv, it.effect_groups, "causes"sv, it.tile_highlights, "whyOneLayer"sv, it.why_list_is_one_layer,
            "unlistedLayerCount"sv, it.unlisted_layer_count, "viewport"sv, it.viewport_size, "rasterCounts"sv, it.raster_counts_since_reset,
            "rasteringFrames"sv, it.frames_rastering_since_reset, "devicePixelsPerCssPixel"sv, it.device_pixels_per_css_pixel);
    }

    static JsonValue from(DevToolsDelegate::CompositorLayerPicture const& it) { return object("rect"sv, it.rect, "size"sv, it.size, "png"sv, it.png_as_base64); }

    static JsonValue from(Web::CSS::StyleSheetIdentifier const& it)
    {
        return object("type"sv, it.type, "domElementUniqueId"sv, it.dom_element_unique_id, "url"sv, it.url, "ruleCount"sv, it.rule_count);
    }

    static JsonValue from(Web::HTML::ScriptRegistryIdentifier const& it) { return object("documentId"sv, it.document_id, "scriptId"sv, it.script_id); }
    static JsonValue from(Web::HTML::ScriptRegistryContent const& it) { return object("contentType"sv, it.content_type, "text"sv, it.text); }

    static JsonValue from(Web::HTML::ScriptRegistryDescription const& it)
    {
        return object("id"sv, it.id, "url"sv, it.url, "displayUrl"sv, it.display_url, "introductionType"sv, it.introduction_type,
            "contentType"sv, it.content_type, "isInlineSource"sv, it.is_inline_source, "sourceStartLine"sv, it.source_start_line,
            "sourceStartColumn"sv, it.source_start_column, "sourceLength"sv, it.source_length);
    }

    static JsonValue from(DebuggerValue const& it)
    {
        auto value = [&] -> JsonValue {
            switch (it.type) {
            case DebuggerValueType::Undefined:
            case DebuggerValueType::Null:
            case DebuggerValueType::Uninitialized:
                return {};
            case DebuggerValueType::Boolean:
                return it.boolean_value;
            case DebuggerValueType::Number:
                // JSON has no number for these.
                if (isnan(it.number_value))
                    return "NaN"sv;
                if (isinf(it.number_value))
                    return it.number_value > 0 ? "Infinity"sv : "-Infinity"sv;
                if (it.number_value == 0 && signbit(it.number_value))
                    return "-0"sv;
                return it.number_value;
            case DebuggerValueType::String:
            case DebuggerValueType::BigInt:
                return from(it.text);
            case DebuggerValueType::Object:
                return object("objectId"sv, it.object_id, "objectClass"sv, it.object_class, "gripFields"sv, it.grip_fields);
            }
            VERIFY_NOT_REACHED();
        };
        return object("type"sv, it.type, "value"sv, value());
    }

    static JsonValue from(DebuggerBinding const& it) { return object("name"sv, it.name, "value"sv, it.value, "writable"sv, it.writable); }

    static JsonValue from(DebuggerProperty const& it)
    {
        return object("name"sv, it.name, "value"sv, it.value, "getter"sv, it.getter, "setter"sv, it.setter, "writable"sv, it.writable,
            "enumerable"sv, it.enumerable, "configurable"sv, it.configurable);
    }

    static JsonValue from(DebuggerObjectProperties const& it) { return object("prototype"sv, it.prototype, "properties"sv, it.properties); }
    static JsonValue from(DebuggerEvaluationResult const& it) { return object("value"sv, it.value, "isThrow"sv, it.is_throw, "exceptionMessage"sv, it.exception_message); }

    static JsonValue from(DebuggerEnvironment const& it)
    {
        return object("id"sv, it.id, "type"sv, it.type, "parentId"sv, it.parent_id, "functionName"sv, it.function_name, "object"sv, it.object,
            "bindings"sv, it.bindings);
    }

    static JsonValue from(DebuggerSourcePosition const& it) { return object("line"sv, it.line, "column"sv, it.column); }
    static JsonValue from(DebuggerLocation const& it) { return object("source"sv, it.source, "line"sv, it.line, "column"sv, it.column); }

    static JsonValue from(DebuggerFrame const& it)
    {
        return object("id"sv, it.id, "displayName"sv, it.display_name, "location"sv, it.location, "thisValue"sv, it.this_value,
            "arguments"sv, it.arguments);
    }

    static JsonValue from(DebuggerPause const& it)
    {
        return object("reason"sv, it.reason, "reasonMessage"sv, it.reason_message, "exception"sv, it.exception, "frames"sv, it.frames);
    }

    static JsonValue from(StackFrame const& it) { return object("function"sv, it.function, "file"sv, it.file, "line"sv, it.line, "column"sv, it.column); }

    static JsonValue from(ConsoleOutput const& it)
    {
        auto output = it.output.visit(
            [](ConsoleLog const& it) {
                return object("type"sv, "log"sv, "level"sv, it.level, "arguments"sv, it.arguments, "logType"sv, it.type, "location"sv, it.location,
                    "stacktrace"sv, it.stacktrace);
            },
            [](ConsoleError const& it) {
                return object("type"sv, "error"sv, "name"sv, it.name, "message"sv, it.message, "trace"sv, it.trace, "insidePromise"sv, it.inside_promise);
            },
            [](ConsoleTrace const& it) { return object("type"sv, "trace"sv, "label"sv, it.label, "stack"sv, it.stack); },
            [](ConsoleGroupEnd const&) { return object("type"sv, "groupEnd"sv); });
        return object("timestamp"sv, it.timestamp, "output"sv, move(output));
    }

    static JsonValue from(DevToolsDelegate::ConsoleInputCompletion const& it) { return object("matches"sv, it.matches, "matchProp"sv, it.match_prop); }

    static JsonValue from(HTTP::Header const& it) { return object("name"sv, it.name, "value"sv, it.value); }

    static JsonValue from(DevToolsDelegate::NetworkRequestData const& it)
    {
        return object("type"sv, "requestStarted"sv, "requestId"sv, it.request_id, "url"sv, it.url, "method"sv, it.method, "startTime"sv, it.start_time,
            "requestHeaders"sv, it.request_headers, "initiatorType"sv, it.initiator_type, "referrerPolicy"sv, it.referrer_policy,
            "isNavigationRequest"sv, it.is_navigation_request, "priority"sv, it.priority);
    }

    static JsonValue from(DevToolsDelegate::NetworkResponseData const& it)
    {
        return object("type"sv, "responseHeadersReceived"sv, "requestId"sv, it.request_id, "statusCode"sv, it.status_code,
            "reasonPhrase"sv, it.reason_phrase, "responseHeaders"sv, it.response_headers, "cacheState"sv, it.cache_state);
    }

    static JsonValue from(Requests::RequestTimingInfo const& it)
    {
        return object("domainLookupStartMicroseconds"sv, it.domain_lookup_start_microseconds,
            "domainLookupEndMicroseconds"sv, it.domain_lookup_end_microseconds,
            "connectStartMicroseconds"sv, it.connect_start_microseconds,
            "connectEndMicroseconds"sv, it.connect_end_microseconds,
            "secureConnectStartMicroseconds"sv, it.secure_connect_start_microseconds,
            "requestStartMicroseconds"sv, it.request_start_microseconds,
            "requestEndMicroseconds"sv, it.request_end_microseconds,
            "responseStartMicroseconds"sv, it.response_start_microseconds,
            "responseEndMicroseconds"sv, it.response_end_microseconds,
            "encodedBodySize"sv, it.encoded_body_size,
            "httpVersionAlpnIdentifier"sv, Requests::alpn_http_version_to_byte_string(it.http_version_alpn_identifier));
    }

    static JsonValue from(DevToolsDelegate::NetworkRequestCompleteData const& it)
    {
        return object("type"sv, "requestFinished"sv, "requestId"sv, it.request_id, "bodySize"sv, it.body_size, "timingInfo"sv, it.timing_info,
            "failureReason"sv, it.network_error.map(Requests::network_error_to_string), "blockedReason"sv, it.network_error.map(blocked_reason).value_or(0));
    }
};

// What the server sent has the members that it says, so a missing one only ever is an optional one.
struct FromJSON {
    template<typename T>
    static T get(JsonObject const& object, StringView name)
    {
        auto value = object.get(name);
        return to<T>(value.has_value() ? *value : JsonValue {});
    }

    template<typename T>
    static T to(JsonValue const& value)
    {
        if constexpr (IsSame<T, JsonValue>)
            return value;
        else if constexpr (IsSame<T, JsonObject>)
            return value.is_object() ? value.as_object() : JsonObject {};
        else if constexpr (IsSame<T, JsonArray>)
            return value.is_array() ? value.as_array() : JsonArray {};
        else if constexpr (IsSame<T, bool>)
            return value.is_bool() && value.as_bool();
        else if constexpr (Integral<T>)
            return value.get_integer<T>().value_or(0);
        else if constexpr (IsSame<T, String>)
            return value.is_string() ? value.as_string() : String {};
        else if constexpr (IsSame<T, Utf16String> || IsSame<T, Utf16FlyString>)
            return T::from_utf8(to<String>(value));
        else if constexpr (IsSame<T, UnixDateTime>)
            return UnixDateTime::from_nanoseconds_since_epoch(to<i64>(value));
        else if constexpr (IsSame<T, Web::UniqueNodeID>)
            return T { to<i64>(value) };
        else if constexpr (NamedEnum<T>)
            return enumerator_named<T>(to<String>(value));
        else if constexpr (IsSpecializationOf<T, Optional>)
            return value.is_null() ? T {} : T { to<typename T::ValueType>(value) };
        else if constexpr (is_vector<T>)
            return vector_to<T>(value);
        else
            return object_to(to<JsonObject>(value), static_cast<T*>(nullptr));
    }

    template<typename T>
    static T enumerator_named(StringView name)
    {
        for (size_t i = 0; i < names<T>.size(); ++i) {
            if (names<T>[i] == name)
                return static_cast<T>(i);
        }
        return static_cast<T>(0);
    }

    template<typename T>
    static T vector_to(JsonValue const& value)
    {
        T values;
        if (value.is_array()) {
            value.as_array().for_each([&](JsonValue const& element) {
                values.append(to<typename T::ValueType>(element));
            });
        }
        return values;
    }

    static HTTP::Cookie::Cookie object_to(JsonObject const& it, HTTP::Cookie::Cookie*)
    {
        return {
            .name = get<String>(it, "name"sv),
            .value = get<String>(it, "value"sv),
            .same_site = get<HTTP::Cookie::SameSite>(it, "sameSite"sv),
            .creation_time = get<UnixDateTime>(it, "creationTime"sv),
            .last_access_time = get<UnixDateTime>(it, "lastAccessTime"sv),
            .expiry_time = get<UnixDateTime>(it, "expiryTime"sv),
            .domain = get<String>(it, "domain"sv),
            .path = get<String>(it, "path"sv),
            .secure = get<bool>(it, "secure"sv),
            .http_only = get<bool>(it, "httpOnly"sv),
            .host_only = get<bool>(it, "hostOnly"sv),
            .persistent = get<bool>(it, "persistent"sv),
            .partition_key = get<Utf16String>(it, "partitionKey"sv),
        };
    }

    static Attribute object_to(JsonObject const& it, Attribute*) { return { get<Utf16FlyString>(it, "name"sv), get<Utf16String>(it, "value"sv) }; }

    static Web::CSS::StyleSheetIdentifier object_to(JsonObject const& it, Web::CSS::StyleSheetIdentifier*)
    {
        return {
            .type = get<Web::CSS::StyleSheetIdentifier::Type>(it, "type"sv),
            .dom_element_unique_id = get<Optional<Web::UniqueNodeID>>(it, "domElementUniqueId"sv),
            .url = get<Optional<Utf16String>>(it, "url"sv),
            .rule_count = get<size_t>(it, "ruleCount"sv),
        };
    }

    static Web::HTML::ScriptRegistryIdentifier object_to(JsonObject const& it, Web::HTML::ScriptRegistryIdentifier*)
    {
        return { get<Web::UniqueNodeID>(it, "documentId"sv), get<u64>(it, "scriptId"sv) };
    }

    static DebuggerConfiguration object_to(JsonObject const& it, DebuggerConfiguration*)
    {
        return {
            .ignore_caught_exceptions = get<bool>(it, "ignoreCaughtExceptions"sv),
            .pause_on_exceptions = get<bool>(it, "pauseOnExceptions"sv),
            .should_pause_on_debugger_statement = get<bool>(it, "shouldPauseOnDebuggerStatement"sv),
            .skip_breakpoints = get<bool>(it, "skipBreakpoints"sv),
        };
    }

    static DebuggerBreakpointLocation object_to(JsonObject const& it, DebuggerBreakpointLocation*)
    {
        return {
            .source_id = get<Optional<Web::HTML::ScriptRegistryIdentifier>>(it, "sourceId"sv),
            .filename = get<Utf16String>(it, "filename"sv),
            .line = get<u32>(it, "line"sv),
            .column = get<Optional<u32>>(it, "column"sv),
        };
    }

    static DebuggerBreakpointOptions object_to(JsonObject const& it, DebuggerBreakpointOptions*)
    {
        return {
            .condition = get<Optional<Utf16String>>(it, "condition"sv),
            .log_value = get<Optional<Utf16String>>(it, "logValue"sv),
            .show_stacktrace = get<bool>(it, "showStacktrace"sv),
        };
    }

    static DebuggerSourcePosition object_to(JsonObject const& it, DebuggerSourcePosition*) { return { get<u32>(it, "line"sv), get<u32>(it, "column"sv) }; }

    static Compositing::CompositorLayerName object_to(JsonObject const& it, Compositing::CompositorLayerName*) { return { get<u64>(it, "layerId"sv), get<String>(it, "name"sv) }; }

    static CompositorLayersOptions object_to(JsonObject const& it, CompositorLayersOptions*)
    {
        return {
            .hidden_layer_ids = get<Vector<u64>>(it, "hidden"sv),
            .selected_layer_ids = get<Vector<u64>>(it, "selected"sv),
            .hovered_layer_id = get<Optional<u64>>(it, "hovered"sv),
            .shows_borders = get<bool>(it, "showsBorders"sv),
            .shows_tiles = get<bool>(it, "showsTiles"sv),
            .flashes_rastered_tiles = get<bool>(it, "flashesRasteredTiles"sv),
            .layer_names = get<Vector<Compositing::CompositorLayerName>>(it, "names"sv),
        };
    }

    static DebuggerBlackboxRange object_to(JsonObject const& it, DebuggerBlackboxRange*)
    {
        return { get<DebuggerSourcePosition>(it, "start"sv), get<DebuggerSourcePosition>(it, "end"sv) };
    }
};

class DevToolsHost::Arguments {
public:
    explicit Arguments(StringView json)
        : m_json(json)
    {
        if (auto arguments = JsonValue::from_string(json); !arguments.is_error())
            m_arguments = arguments.release_value();
    }

    template<typename T>
    T as() const { return FromJSON::to<T>(m_arguments); }

    template<typename T>
    T get(StringView name) const { return m_arguments.is_object() ? FromJSON::get<T>(m_arguments.as_object(), name) : T {}; }

    // NB: The number comes from the client in the end, which had it from the page.
    ErrorOr<Optional<Web::CSS::PseudoElement>> pseudo_element() const
    {
        auto number = get<Optional<u64>>("pseudoElement"sv);
        if (!number.has_value())
            return Optional<Web::CSS::PseudoElement> {};
        if (*number >= to_underlying(Web::CSS::PseudoElement::KnownPseudoElementCount))
            return Error::from_string_literal("There is no such pseudo-element");
        return static_cast<Web::CSS::PseudoElement>(*number);
    }

    String json() const { return MUST(String::from_utf8(m_json)); }

private:
    StringView m_json;
    JsonValue m_arguments;
};

// The callback of a request. It answers exactly once: if it was dropped without a call, the client gets an error, as it
// would wait forever otherwise.
class Answer {
    AK_MAKE_NONCOPYABLE(Answer);

public:
    Answer(DevToolsHost& host, FFI::WaitId wait)
        : m_host(host.make_weak_ptr())
        , m_wait(wait)
    {
    }

    Answer(Answer&& other)
        : m_host(move(other.m_host))
        , m_wait(exchange(other.m_wait, 0))
    {
    }

    ~Answer() { give(false, "The browser gave no answer"sv); }

    void give(bool succeeded, StringView json_or_error_message)
    {
        if (auto wait = exchange(m_wait, 0); wait != 0 && m_host)
            m_host->complete(wait, succeeded, json_or_error_message);
    }

    template<typename T, typename E>
    void operator()(ErrorOr<T, E>&& result)
    {
        if (result.is_error())
            give(false, MUST(String::formatted("{}", result.error())));
        else if constexpr (IsVoid<T>)
            give(true, "null"sv);
        else
            (*this)(result.release_value());
    }

    template<typename T>
    void operator()(T&& value)
    {
        give(true, ToJSON::from(forward<T>(value)).serialized());
    }

private:
    WeakPtr<DevToolsHost> m_host;
    FFI::WaitId m_wait { 0 };
};

DevToolsHost::DevToolsHost(DevToolsDelegate& delegate)
    : m_delegate(delegate)
{
    FFI::DevToolsHost const callbacks {
        .context = this,
        .target_process = [](void* context, FFI::ViewId view, i64* process_id, bool* is_privileged) {
            auto target = static_cast<DevToolsHost*>(context)->m_delegate.target_process(view);
            if (!target.has_value())
                return false;
            *process_id = target->process_id;
            *is_privileged = target->is_privileged;
            return true; },
        .call = [](void* context, FFI::HostCall call, FFI::ViewId view, ReadonlyBytes arguments, void* result, FFI::OnText on_result) {
            auto value = static_cast<DevToolsHost*>(context)->call(call, view, Arguments { arguments });
            auto text = value.is_error() ? MUST(String::formatted("{}", value.error())) : value.value().serialized();
            on_result(result, text.bytes());
            return !value.is_error(); },
        .request = [](void* context, FFI::HostRequest request, FFI::ViewId view, FFI::WaitId wait, ReadonlyBytes arguments) { static_cast<DevToolsHost*>(context)->request(request, view, wait, Arguments { arguments }); },
        .subscribe = [](void* context, FFI::HostTopic topic, FFI::ViewId view, FFI::SubscriptionId subscription, ReadonlyBytes) { static_cast<DevToolsHost*>(context)->subscribe(topic, view, subscription); },
        .unsubscribe = [](void* context, FFI::HostTopic, FFI::ViewId, FFI::SubscriptionId subscription) { static_cast<DevToolsHost*>(context)->unsubscribe(subscription); },
    };
    m_server = FFI::devtools_server_create(&callbacks);
}

DevToolsHost::~DevToolsHost()
{
    // NB: The sessions unsubscribe as the server ends, and nothing that this makes the delegate say may reach the server.
    FFI::devtools_server_destroy(exchange(m_server, nullptr));
}

void DevToolsHost::complete(FFI::WaitId wait, bool succeeded, StringView json_or_error_message)
{
    if (m_server)
        FFI::devtools_server_complete(m_server, wait, succeeded, json_or_error_message.bytes());
}

void DevToolsHost::send_event(FFI::SubscriptionId subscription, StringView json, ReadonlyBytes bytes)
{
    if (m_server)
        FFI::devtools_server_event(m_server, subscription, json.bytes(), bytes);
}

static JsonValue device_description()
{
    return ToJSON::object("name"sv, StringView { BROWSER_NAME, __builtin_strlen(BROWSER_NAME) },
        "version"sv, StringView { BROWSER_VERSION, __builtin_strlen(BROWSER_VERSION) },
        "buildId"sv, Core::Version::read_long_version_string(),
        "userAgent"sv, Web::default_user_agent,
        "os"sv, StringView { OS_STRING, __builtin_strlen(OS_STRING) },
        "arch"sv, StringView { CPU_STRING, __builtin_strlen(CPU_STRING) });
}

ErrorOr<JsonValue> DevToolsHost::call(FFI::HostCall call, FFI::ViewId view, Arguments const& arguments)
{
    auto node_id = [&] { return arguments.get<Web::UniqueNodeID>("nodeId"sv); };
    auto endpoint = [&] { return arguments.get<Web::StorageAPI::StorageEndpointType>("endpoint"sv); };

    switch (call) {
    case FFI::HostCall::TabList:
        return ToJSON::from(m_delegate.tab_list());
    case FFI::HostCall::CssPropertyList:
        return ToJSON::from(m_delegate.css_property_list());
    case FFI::HostCall::ExtensionIdForSource:
        return ToJSON::from(m_delegate.extension_id_for_source(arguments.get<String>("source"sv)));
    case FFI::HostCall::DeviceDescription:
        return device_description();

    case FFI::HostCall::NavigateTab:
        m_delegate.navigate_tab(view, arguments.get<String>("url"sv));
        break;
    case FFI::HostCall::ReloadTab:
        m_delegate.reload_tab(view, arguments.get<bool>("bypassCache"sv));
        break;
    case FFI::HostCall::TraverseHistory:
        m_delegate.traverse_the_history_by_delta(view, arguments.get<int>("delta"sv));
        break;

    case FFI::HostCall::SavedSiteState:
        return ToJSON::from(m_delegate.saved_site_state(view, arguments.get<String>("site"sv)));
    case FFI::HostCall::SaveSiteState:
        TRY(m_delegate.save_site_state(view, arguments.get<String>("site"sv), arguments.get<String>("state"sv)));
        break;

    case FFI::HostCall::Cookies:
        return ToJSON::from(m_delegate.cookies(view));
    case FFI::HostCall::SetCookie:
        TRY(m_delegate.set_cookie(view, arguments.get<Optional<HTTP::Cookie::Cookie>>("oldCookie"sv), arguments.get<HTTP::Cookie::Cookie>("cookie"sv)));
        break;
    case FFI::HostCall::DeleteCookies:
        m_delegate.delete_cookies(view, arguments.get<Vector<HTTP::Cookie::Cookie>>("cookies"sv));
        break;
    case FFI::HostCall::SetStorageItem:
        return ToJSON::from(TRY(m_delegate.set_storage_item(view, endpoint(), arguments.get<String>("host"sv), arguments.get<String>("key"sv), arguments.get<String>("value"sv))));
    case FFI::HostCall::RemoveStorageItem:
        return ToJSON::from(TRY(m_delegate.remove_storage_item(view, endpoint(), arguments.get<String>("host"sv), arguments.get<String>("key"sv))));
    case FFI::HostCall::ClearStorage:
        TRY(m_delegate.clear_storage(view, endpoint(), arguments.get<String>("host"sv)));
        break;

    case FFI::HostCall::ClearInspectedDomNode:
        m_delegate.clear_inspected_dom_node(view);
        break;
    case FFI::HostCall::ClearNodePicker:
        m_delegate.clear_node_picker(view);
        break;
    case FFI::HostCall::HighlightDomNode:
        m_delegate.highlight_dom_node(view, node_id(), TRY(arguments.pseudo_element()));
        break;
    case FFI::HostCall::ClearHighlightedDomNode:
        m_delegate.clear_highlighted_dom_node(view);
        break;
    case FFI::HostCall::HighlightFlexbox:
        m_delegate.highlight_flexbox(view, node_id(), arguments.get<JsonValue>("options"sv));
        break;
    case FFI::HostCall::ClearFlexboxHighlight:
        m_delegate.clear_flexbox_highlight(view, node_id());
        break;
    case FFI::HostCall::HighlightGrid:
        m_delegate.highlight_grid(view, node_id(), arguments.get<JsonValue>("options"sv));
        break;
    case FFI::HostCall::ClearGridHighlight:
        m_delegate.clear_grid_highlight(view, node_id());
        break;

    case FFI::HostCall::SetCompositorLayersOptions:
        m_delegate.set_compositor_layers_options(view, arguments.as<CompositorLayersOptions>());
        break;
    case FFI::HostCall::ResetCompositorLayerRasterCounts:
        m_delegate.reset_compositor_layer_raster_counts(view);
        break;

    case FFI::HostCall::ConfigureDebugger:
        m_delegate.configure_debugger(view, arguments.as<DebuggerConfiguration>());
        break;
    case FFI::HostCall::InterruptDebugger:
        m_delegate.interrupt_debugger(view);
        break;
    case FFI::HostCall::ResumeDebugger:
        m_delegate.resume_debugger(view, arguments.get<DebuggerResumeMode>("mode"sv));
        break;
    case FFI::HostCall::UpdateDebuggerBlackboxing:
        m_delegate.update_debugger_blackboxing(view, arguments.get<Utf16String>("url"sv),
            arguments.get<Vector<DebuggerBlackboxRange>>("ranges"sv),
            arguments.get<DebuggerBlackboxingOperation>("operation"sv));
        break;

    case FFI::HostCall::StartSendingConsoleOutput:
        m_delegate.start_sending_console_output(view, arguments.get<bool>("messages"sv), arguments.get<bool>("errors"sv));
        break;
    }
    return JsonValue {};
}

void DevToolsHost::request(FFI::HostRequest request, FFI::ViewId view, FFI::WaitId wait, Arguments const& arguments)
{
    Answer answer { *this, wait };
    auto node_id = [&] { return arguments.get<Web::UniqueNodeID>("nodeId"sv); };
    auto attributes = [&] { return arguments.get<Vector<Attribute>>("attributes"sv); };

    switch (request) {
    case FFI::HostRequest::InspectStorage:
        m_delegate.inspect_storage(view, arguments.get<Web::StorageAPI::StorageEndpointType>("endpoint"sv), move(answer));
        break;
    case FFI::HostRequest::InspectIndexedDatabaseStorage:
        m_delegate.inspect_indexed_database_storage(view, move(answer));
        break;
    case FFI::HostRequest::InspectIndexedDatabaseObjects:
        m_delegate.inspect_indexed_database_objects(view, arguments.get<String>("host"sv), arguments.get<Optional<JsonArray>>("names"sv),
            arguments.get<JsonObject>("options"sv), move(answer));
        break;
    case FFI::HostRequest::DeleteIndexedDatabase:
        m_delegate.delete_indexed_database(view, arguments.get<String>("host"sv), arguments.get<String>("name"sv), move(answer));
        break;
    case FFI::HostRequest::ClearIndexedDatabaseObjectStore:
        m_delegate.clear_indexed_database_object_store(view, arguments.get<String>("host"sv), arguments.get<String>("name"sv), move(answer));
        break;
    case FFI::HostRequest::DeleteIndexedDatabaseRecord:
        m_delegate.delete_indexed_database_record(view, arguments.get<String>("host"sv), arguments.get<String>("name"sv), move(answer));
        break;

    case FFI::HostRequest::AnswerRequest:
        m_delegate.answer_request(view, arguments.json(), [answer = move(answer)](ErrorOr<String> json) mutable {
            if (json.is_error())
                answer(move(json));
            else
                answer.give(true, json.value());
        });
        break;
    case FFI::HostRequest::InspectAccessibilityTree:
        m_delegate.inspect_accessibility_tree(view, move(answer));
        break;
    case FFI::HostRequest::InspectDomNode: {
        auto pseudo_element = arguments.pseudo_element();
        if (pseudo_element.is_error()) {
            answer(ErrorOr<void> { pseudo_element.release_error() });
            break;
        }
        m_delegate.inspect_dom_node(view, arguments.get<DOMNodeProperties::Type>("property"sv), node_id(), pseudo_element.release_value(),
            arguments.get<JsonObject>("options"sv), move(answer));
        break;
    }
    case FFI::HostRequest::InspectGridLayouts:
        m_delegate.inspect_grid_layouts(view, node_id(), move(answer));
        break;
    case FFI::HostRequest::InspectCurrentGrid:
        m_delegate.inspect_current_grid(view, node_id(), move(answer));
        break;
    case FFI::HostRequest::InspectCurrentFlexbox:
        m_delegate.inspect_current_flexbox(view, node_id(), arguments.get<bool>("onlyLookAtParents"sv), move(answer));
        break;
    case FFI::HostRequest::GetDomNodeInnerHtml:
        m_delegate.get_dom_node_inner_html(view, node_id(), move(answer));
        break;
    case FFI::HostRequest::GetDomNodeOuterHtml:
        m_delegate.get_dom_node_outer_html(view, node_id(), move(answer));
        break;
    case FFI::HostRequest::SetDomNodeOuterHtml:
        m_delegate.set_dom_node_outer_html(view, node_id(), arguments.get<String>("html"sv), move(answer));
        break;
    case FFI::HostRequest::SetDomNodeText:
        m_delegate.set_dom_node_text(view, node_id(), arguments.get<String>("text"sv), move(answer));
        break;
    case FFI::HostRequest::SetDomNodeTag:
        m_delegate.set_dom_node_tag(view, node_id(), arguments.get<Utf16FlyString>("tag"sv), move(answer));
        break;
    case FFI::HostRequest::AddDomNodeAttributes:
        m_delegate.add_dom_node_attributes(view, node_id(), attributes(), move(answer));
        break;
    case FFI::HostRequest::ReplaceDomNodeAttribute:
        m_delegate.replace_dom_node_attribute(view, node_id(), arguments.get<Utf16FlyString>("name"sv), attributes(), move(answer));
        break;
    case FFI::HostRequest::CreateChildElement:
        m_delegate.create_child_element(view, node_id(), move(answer));
        break;
    case FFI::HostRequest::InsertDomNodeBefore:
        m_delegate.insert_dom_node_before(view, node_id(), arguments.get<Web::UniqueNodeID>("parentNodeId"sv),
            arguments.get<Optional<Web::UniqueNodeID>>("siblingNodeId"sv), move(answer));
        break;
    case FFI::HostRequest::CloneDomNode:
        m_delegate.clone_dom_node(view, node_id(), move(answer));
        break;
    case FFI::HostRequest::RemoveDomNode:
        m_delegate.remove_dom_node(view, node_id(), move(answer));
        break;
    case FFI::HostRequest::ResolveDomNodeUrl:
        m_delegate.resolve_dom_node_url(view, arguments.get<Optional<Web::UniqueNodeID>>("nodeId"sv), arguments.get<String>("url"sv), move(answer));
        break;

    case FFI::HostRequest::RetrieveStyleSheets:
        m_delegate.retrieve_style_sheets(view, move(answer));
        break;
    case FFI::HostRequest::RetrieveStyleSheetSource:
        m_delegate.retrieve_style_sheet_source(view, arguments.as<Web::CSS::StyleSheetIdentifier>(), move(answer));
        break;
    case FFI::HostRequest::RetrieveSources:
        m_delegate.retrieve_sources(view, move(answer));
        break;
    case FFI::HostRequest::RetrieveSource:
        m_delegate.retrieve_source(view, arguments.as<Web::HTML::ScriptRegistryIdentifier>(), move(answer));
        break;

    case FFI::HostRequest::TakeCompositorLayerPicture:
        m_delegate.take_compositor_layer_picture(view, arguments.get<u64>("layerId"sv), arguments.get<u32>("maximumSize"sv), move(answer));
        break;

    case FFI::HostRequest::SetDebuggerBreakpoint:
        m_delegate.set_debugger_breakpoint(view, arguments.get<DebuggerBreakpointLocation>("location"sv),
            arguments.get<DebuggerBreakpointOptions>("options"sv), move(answer));
        break;
    case FFI::HostRequest::RemoveDebuggerBreakpoint:
        m_delegate.remove_debugger_breakpoint(view, arguments.get<DebuggerBreakpointLocation>("location"sv), move(answer));
        break;
    case FFI::HostRequest::RetrieveDebuggerEnvironments:
        m_delegate.retrieve_debugger_environments(view, arguments.get<u64>("frameId"sv), move(answer));
        break;
    case FFI::HostRequest::EvaluateJavaScriptInDebuggerFrame:
        m_delegate.evaluate_javascript_in_debugger_frame(view, arguments.get<u64>("frameId"sv), arguments.get<String>("source"sv), move(answer));
        break;
    case FFI::HostRequest::RetrieveDebuggerObjectProperties:
        m_delegate.retrieve_debugger_object_properties(view, arguments.get<u64>("objectId"sv), arguments.get<DebuggerObjectScope>("scope"sv), move(answer));
        break;
    case FFI::HostRequest::RetrieveDebuggerSourcePositions:
        m_delegate.retrieve_debugger_source_positions(view, arguments.as<Web::HTML::ScriptRegistryIdentifier>(), move(answer));
        break;

    case FFI::HostRequest::EvaluateJavaScript:
        m_delegate.evaluate_javascript(view, arguments.get<String>("source"sv), move(answer));
        break;
    case FFI::HostRequest::EvaluateConsoleInput:
        m_delegate.evaluate_console_input(view, arguments.get<String>("source"sv), move(answer));
        break;
    case FFI::HostRequest::CompleteConsoleInput:
        m_delegate.complete_console_input(view, arguments.get<String>("input"sv), move(answer));
        break;
    }
}

void DevToolsHost::subscribe(FFI::HostTopic topic, FFI::ViewId view, FFI::SubscriptionId id)
{
    // NB: Only the topics whose subscribers the delegate tells apart can have more than one in a tab.
    auto has_listener_ids = first_is_one_of(topic, FFI::HostTopic::StorageChanges, FFI::HostTopic::IndexedDatabaseChanges);
    if (!has_listener_ids)
        m_subscriptions.remove_all_matching([&](auto const& it) { return it.topic == topic && it.view == view; });
    m_subscriptions.empend(topic, view, id, 0u);
    auto set_listener_id = [&](u64 listener_id) {
        // NB: The delegate may have called back, and so changed the subscriptions.
        if (auto subscription = m_subscriptions.find_if([&](auto const& it) { return it.id == id; }); !subscription.is_end())
            subscription->listener_id = listener_id;
    };

    auto send = [host = make_weak_ptr(), id](auto&& event, ReadonlyBytes bytes = {}) {
        if (host)
            host->send_event(id, ToJSON::from(forward<decltype(event)>(event)).serialized(), bytes);
    };

    switch (topic) {
    case FFI::HostTopic::Client:
        m_delegate.did_connect_devtools_client(view);
        break;
    case FFI::HostTopic::NavigationEvents:
        m_delegate.listen_for_navigation_events(
            view,
            [send](String url) { send(ToJSON::object("type"sv, "started"sv, "url"sv, url)); },
            [send](String url, String title) { send(ToJSON::object("type"sv, "finished"sv, "url"sv, url, "title"sv, title)); });
        break;
    case FFI::HostTopic::HostCookieChanges:
        m_delegate.listen_for_host_cookie_changes(view, move(send));
        break;
    case FFI::HostTopic::StorageChanges:
        set_listener_id(m_delegate.add_storage_change_listener(view, move(send)));
        break;
    case FFI::HostTopic::IndexedDatabaseChanges:
        set_listener_id(m_delegate.add_indexed_database_change_listener(view, move(send)));
        break;
    case FFI::HostTopic::DomChanges:
        m_delegate.listen_for_dom_changes(view, [host = make_weak_ptr(), id](String changes) {
            if (host)
                host->send_event(id, changes);
        });
        break;
    case FFI::HostTopic::NodePicker:
        m_delegate.start_node_picker(view, move(send));
        break;
    case FFI::HostTopic::PointPicker:
        m_delegate.start_point_picker(view, move(send));
        break;
    case FFI::HostTopic::CompositorLayers:
        m_delegate.listen_for_compositor_layers(view, move(send));
        break;
    case FFI::HostTopic::InspectElementRequests:
        m_delegate.listen_for_inspect_element_requests(view, move(send));
        break;
    case FFI::HostTopic::Sources:
        m_delegate.listen_for_sources(view, move(send));
        break;
    case FFI::HostTopic::Debugger:
        m_delegate.attach_debugger(
            view,
            [send](DebuggerPause pause) { send(ToJSON::object("type"sv, "paused"sv, "pause"sv, pause)); },
            [send] { send(ToJSON::object("type"sv, "resumed"sv)); });
        break;
    case FFI::HostTopic::ConsoleMessages:
        m_delegate.listen_for_console_messages(view, move(send));
        break;
    case FFI::HostTopic::NetworkEvents:
        m_delegate.listen_for_network_events(
            view,
            [send](DevToolsDelegate::NetworkRequestData request) { send(request, request.request_body); },
            [send](DevToolsDelegate::NetworkResponseData response) { send(response); },
            [send](u64 request_id, ByteBuffer data) { send(ToJSON::object("type"sv, "responseBodyReceived"sv, "requestId"sv, request_id), data); },
            [send](DevToolsDelegate::NetworkRequestCompleteData data) { send(data); });
        break;
    }
}

void DevToolsHost::unsubscribe(FFI::SubscriptionId id)
{
    // NB: There is none if another one took its place, which then must go on.
    auto index = m_subscriptions.find_first_index_if([&](auto const& it) { return it.id == id; });
    if (!index.has_value())
        return;
    auto [topic, view, _, listener_id] = m_subscriptions.take(*index);

    switch (topic) {
    case FFI::HostTopic::Client:
        m_delegate.did_disconnect_devtools_client(view);
        break;
    case FFI::HostTopic::NavigationEvents:
        m_delegate.stop_listening_for_navigation_events(view);
        break;
    case FFI::HostTopic::HostCookieChanges:
        m_delegate.stop_listening_for_host_cookie_changes(view);
        break;
    case FFI::HostTopic::StorageChanges:
        m_delegate.remove_storage_change_listener(view, listener_id);
        break;
    case FFI::HostTopic::IndexedDatabaseChanges:
        m_delegate.remove_indexed_database_change_listener(view, listener_id);
        break;
    case FFI::HostTopic::DomChanges:
        m_delegate.stop_listening_for_dom_changes(view);
        break;
    case FFI::HostTopic::NodePicker:
        m_delegate.stop_node_picker(view);
        break;
    case FFI::HostTopic::PointPicker:
        m_delegate.stop_point_picker(view);
        break;
    case FFI::HostTopic::CompositorLayers:
        m_delegate.stop_listening_for_compositor_layers(view);
        break;
    case FFI::HostTopic::InspectElementRequests:
        m_delegate.stop_listening_for_inspect_element_requests(view);
        break;
    case FFI::HostTopic::Sources:
        m_delegate.stop_listening_for_sources(view);
        break;
    case FFI::HostTopic::Debugger:
        m_delegate.detach_debugger(view);
        break;
    case FFI::HostTopic::ConsoleMessages:
        m_delegate.stop_listening_for_console_messages(view);
        break;
    case FFI::HostTopic::NetworkEvents:
        m_delegate.stop_listening_for_network_events(view);
        break;
    }
}

}
