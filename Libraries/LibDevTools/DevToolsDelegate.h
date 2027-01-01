/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <LibDevTools/Actors/CSSPropertiesActor.h>
#include <LibDevTools/Actors/PageStyleActor.h>
#include <LibDevTools/Actors/TabActor.h>
#include <LibDevTools/Forward.h>
#include <LibHTTP/Cookie/Cookie.h>
#include <LibHTTP/Header.h>
#include <LibRequests/CacheState.h>
#include <LibRequests/RequestTimingInfo.h>
#include <LibWebCommon/CSS/PseudoElement.h>
#include <LibWebCommon/CSS/StyleSheetIdentifier.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/RequestPriority.h>
#include <LibWebCommon/Forward.h>
#include <LibWebCommon/HTML/Scripting/ScriptRegistryTypes.h>
#include <LibWebCommon/StorageAPI/StorageEndpoint.h>
#include <LibWebCommon/WebView/DOMNodeProperties.h>
#include <LibWebCommon/WebView/Debugger.h>
#include <LibWebView/Forward.h>

namespace DevTools {

class DEVTOOLS_API DevToolsDelegate {
public:
    virtual ~DevToolsDelegate() = default;

    virtual Optional<String> extension_id_for_source(StringView) const { return {}; }
    virtual Vector<TabDescription> tab_list() const { return {}; }
    virtual Vector<CSSProperty> css_property_list() const { return {}; }
    virtual void navigate_tab(TabDescription const&, String const&) const { }
    virtual void reload_tab(TabDescription const&, bool bypass_cache) const { (void)bypass_cache; }
    virtual void traverse_the_history_by_delta(TabDescription const&, int) const { }
    virtual Vector<HTTP::Cookie::Cookie> cookies(TabDescription const&) const { return {}; }
    virtual ErrorOr<void> set_cookie(TabDescription const&, Optional<HTTP::Cookie::Cookie>, HTTP::Cookie::Cookie) const { return {}; }
    virtual void delete_cookies(TabDescription const&, Vector<HTTP::Cookie::Cookie>) const { }
    using OnHostCookieChange = Function<void(Vector<HTTP::Cookie::Cookie>)>;
    virtual void listen_for_host_cookie_changes(TabDescription const&, OnHostCookieChange) const { }
    virtual void stop_listening_for_host_cookie_changes(TabDescription const&) const { }

    struct StorageItem {
        String name;
        String value;
    };

    using OnStorageItemsReceived = Function<void(ErrorOr<Vector<StorageItem>>)>;
    virtual void inspect_storage(TabDescription const&, Web::StorageAPI::StorageEndpointType, OnStorageItemsReceived) const { }
    virtual ErrorOr<Optional<String>> set_storage_item(TabDescription const&, Web::StorageAPI::StorageEndpointType, String const&, String const&, String const&) const { return Optional<String> {}; }
    virtual ErrorOr<Optional<String>> remove_storage_item(TabDescription const&, Web::StorageAPI::StorageEndpointType, String const&, String const&) const { return Optional<String> {}; }
    virtual ErrorOr<void> clear_storage(TabDescription const&, Web::StorageAPI::StorageEndpointType, String const&) const { return {}; }

    struct StorageChange {
        enum class Type : u8 {
            Added,
            Changed,
            Deleted,
            Cleared,
        };

        Web::StorageAPI::StorageEndpointType storage_endpoint;
        String host;
        Type type;
        Optional<String> key;
    };

    using OnStorageChange = Function<void(StorageChange)>;
    virtual u64 add_storage_change_listener(TabDescription const&, OnStorageChange) const { return 0; }
    virtual void remove_storage_change_listener(TabDescription const&, u64) const { }

    using OnIndexedDBInspectionComplete = Function<void(ErrorOr<JsonObject>)>;
    virtual void inspect_indexed_database_storage(TabDescription const&, OnIndexedDBInspectionComplete) const { }
    virtual void inspect_indexed_database_objects(TabDescription const&, String const&, Optional<JsonArray>, JsonObject, OnIndexedDBInspectionComplete) const { }
    virtual void delete_indexed_database(TabDescription const&, String const&, String const&, OnIndexedDBInspectionComplete) const { }
    virtual void clear_indexed_database_object_store(TabDescription const&, String const&, String const&, OnIndexedDBInspectionComplete) const { }
    virtual void delete_indexed_database_record(TabDescription const&, String const&, String const&, OnIndexedDBInspectionComplete) const { }
    using OnIndexedDatabaseChange = Function<void(JsonObject)>;
    virtual u64 add_indexed_database_change_listener(TabDescription const&, OnIndexedDatabaseChange) const { return 0; }
    virtual void remove_indexed_database_change_listener(TabDescription const&, u64) const { }

    using OnTabInspectionComplete = Function<void(ErrorOr<JsonValue>)>;
    virtual void inspect_tab(TabDescription const&, OnTabInspectionComplete) const { }

    using OnAccessibilityTreeInspectionComplete = Function<void(ErrorOr<JsonValue>)>;
    virtual void inspect_accessibility_tree(TabDescription const&, OnAccessibilityTreeInspectionComplete) const { }

    using OnDOMNodePropertiesReceived = Function<void(WebView::DOMNodeProperties)>;
    virtual void inspect_dom_node(TabDescription const&, WebView::DOMNodeProperties::Type, Web::UniqueNodeID, Optional<Web::CSS::PseudoElement>, JsonObject options, OnDOMNodePropertiesReceived) const { (void)options; }
    virtual void clear_inspected_dom_node(TabDescription const&) const { }

    struct NodePickerEvent {
        enum class Type : u8 {
            Hovered,
            Picked,
            Previewed,
            Canceled,
        };

        Type type;
        Optional<Web::UniqueNodeID> node_id;
    };

    using OnNodePickerEvent = Function<void(NodePickerEvent)>;
    virtual void start_node_picker(TabDescription const&, OnNodePickerEvent) const { }
    virtual void stop_node_picker(TabDescription const&) const { }
    virtual void clear_node_picker(TabDescription const&) const { }

    using OnGridLayoutsReceived = Function<void(JsonArray)>;
    using OnCurrentGridReceived = Function<void(Optional<JsonObject>)>;
    using OnCurrentFlexboxReceived = Function<void(Optional<JsonObject>)>;
    virtual void inspect_grid_layouts(TabDescription const&, Web::UniqueNodeID, OnGridLayoutsReceived) const { }
    virtual void inspect_current_grid(TabDescription const&, Web::UniqueNodeID, OnCurrentGridReceived) const { }
    virtual void inspect_current_flexbox(TabDescription const&, Web::UniqueNodeID, bool, OnCurrentFlexboxReceived) const { }

    virtual void highlight_dom_node(TabDescription const&, Web::UniqueNodeID, Optional<Web::CSS::PseudoElement>) const { }
    virtual void clear_highlighted_dom_node(TabDescription const&) const { }
    virtual void highlight_flexbox(TabDescription const&, Web::UniqueNodeID, JsonValue) const { }
    virtual void clear_flexbox_highlight(TabDescription const&, Web::UniqueNodeID) const { }
    virtual void highlight_grid(TabDescription const&, Web::UniqueNodeID, JsonValue) const { }
    virtual void clear_grid_highlight(TabDescription const&, Web::UniqueNodeID) const { }

    // A request about the DOM or the style rules of the page, and its answer, which are both JSON objects. The answer has
    // the member "error" alone where the request has none.
    using OnRequestAnswered = Function<void(ErrorOr<String>)>;
    virtual void answer_request(TabDescription const&, String const&, OnRequestAnswered) const { }

    // The changes to the DOM since the last ones, as a JSON array.
    using OnDOMChangesReceived = Function<void(String)>;
    virtual void listen_for_dom_changes(TabDescription const&, OnDOMChangesReceived) const { }
    virtual void stop_listening_for_dom_changes(TabDescription const&) const { }

    using OnDOMMutationReceived = Function<void(WebView::Mutation)>;
    virtual void listen_for_dom_mutations(TabDescription const&, OnDOMMutationReceived) const { }
    virtual void stop_listening_for_dom_mutations(TabDescription const&) const { }

    using OnDOMNodeHTMLReceived = Function<void(ErrorOr<String>)>;
    using OnDOMNodeEditComplete = Function<void(ErrorOr<Web::UniqueNodeID>)>;
    virtual void get_dom_node_inner_html(TabDescription const&, Web::UniqueNodeID, OnDOMNodeHTMLReceived) const { }
    virtual void get_dom_node_outer_html(TabDescription const&, Web::UniqueNodeID, OnDOMNodeHTMLReceived) const { }
    virtual void set_dom_node_outer_html(TabDescription const&, Web::UniqueNodeID, String const&, OnDOMNodeEditComplete) const { }
    virtual void set_dom_node_text(TabDescription const&, Web::UniqueNodeID, String const&, OnDOMNodeEditComplete) const { }
    virtual void set_dom_node_tag(TabDescription const&, Web::UniqueNodeID, Utf16FlyString const&, OnDOMNodeEditComplete) const { }
    virtual void add_dom_node_attributes(TabDescription const&, Web::UniqueNodeID, ReadonlySpan<WebView::Attribute>, OnDOMNodeEditComplete) const { }
    virtual void replace_dom_node_attribute(TabDescription const&, Web::UniqueNodeID, Utf16FlyString const&, ReadonlySpan<WebView::Attribute>, OnDOMNodeEditComplete) const { }
    virtual void create_child_element(TabDescription const&, Web::UniqueNodeID, OnDOMNodeEditComplete) const { }
    virtual void insert_dom_node_before(TabDescription const&, Web::UniqueNodeID, Web::UniqueNodeID, Optional<Web::UniqueNodeID>, OnDOMNodeEditComplete) const { }
    virtual void clone_dom_node(TabDescription const&, Web::UniqueNodeID, OnDOMNodeEditComplete) const { }
    virtual void remove_dom_node(TabDescription const&, Web::UniqueNodeID, OnDOMNodeEditComplete) const { }

    using OnResolvedURLReceived = Function<void(ErrorOr<String>)>;
    virtual void resolve_dom_node_url(TabDescription const&, Optional<Web::UniqueNodeID>, String const&, OnResolvedURLReceived) const { }

    struct ConsoleInputCompletion {
        // No matches at all, rather than an empty list, means the input doesn't end in a name to complete.
        Optional<Vector<String>> matches;
        String match_prop;
    };
    using OnConsoleInputCompleted = Function<void(ErrorOr<ConsoleInputCompletion>)>;
    virtual void complete_console_input(TabDescription const&, String const&, OnConsoleInputCompleted on_complete) const { on_complete(ConsoleInputCompletion {}); }

    using OnStyleSheetsReceived = Function<void(ErrorOr<Vector<Web::CSS::StyleSheetIdentifier>>)>;
    using OnStyleSheetSourceReceived = Function<void(Utf16String)>;
    virtual void retrieve_style_sheets(TabDescription const&, OnStyleSheetsReceived) const { }
    virtual void retrieve_style_sheet_source(TabDescription const&, Web::CSS::StyleSheetIdentifier const&, OnStyleSheetSourceReceived) const { }

    using OnSourcesReceived = Function<void(ErrorOr<Vector<Web::HTML::ScriptRegistryDescription>>)>;
    using OnSourceReceived = Function<void(ErrorOr<Web::HTML::ScriptRegistryContent>)>;
    using OnSourceAvailable = Function<void(Web::HTML::ScriptRegistryDescription)>;
    virtual void retrieve_sources(TabDescription const&, OnSourcesReceived) const { }
    virtual void retrieve_source(TabDescription const&, Web::HTML::ScriptRegistryIdentifier, OnSourceReceived) const { }
    virtual void listen_for_sources(TabDescription const&, OnSourceAvailable) const { }
    virtual void stop_listening_for_sources(TabDescription const&) const { }

    using OnDebuggerPaused = Function<void(WebView::DebuggerPause)>;
    using OnDebuggerResumed = Function<void()>;
    using OnDebuggerBreakpointOperationComplete = Function<void(ErrorOr<void>)>;
    using OnDebuggerEnvironmentsReceived = Function<void(ErrorOr<Vector<WebView::DebuggerEnvironment>>)>;
    using OnDebuggerEvaluationComplete = Function<void(ErrorOr<WebView::DebuggerEvaluationResult, String>)>;
    using OnDebuggerObjectPropertiesReceived = Function<void(ErrorOr<WebView::DebuggerObjectProperties, String>)>;
    using OnDebuggerSourcePositionsReceived = Function<void(ErrorOr<Vector<WebView::DebuggerSourcePosition>>)>;
    virtual void attach_debugger(TabDescription const&, OnDebuggerPaused, OnDebuggerResumed) const { }
    virtual void configure_debugger(TabDescription const&, WebView::DebuggerConfiguration) const { }
    virtual void detach_debugger(TabDescription const&) const { }
    virtual void interrupt_debugger(TabDescription const&) const { }
    virtual void resume_debugger(TabDescription const&, WebView::DebuggerResumeMode) const { }
    virtual void update_debugger_blackboxing(TabDescription const&, Utf16String, Vector<WebView::DebuggerBlackboxRange>, WebView::DebuggerBlackboxingOperation) const { }
    virtual void set_debugger_breakpoint(TabDescription const&, WebView::DebuggerBreakpointLocation, WebView::DebuggerBreakpointOptions, OnDebuggerBreakpointOperationComplete) const { }
    virtual void remove_debugger_breakpoint(TabDescription const&, WebView::DebuggerBreakpointLocation, OnDebuggerBreakpointOperationComplete) const { }
    virtual void retrieve_debugger_environments(TabDescription const&, u64, OnDebuggerEnvironmentsReceived) const { }
    virtual void evaluate_javascript_in_debugger_frame(TabDescription const&, u64, String const&, OnDebuggerEvaluationComplete) const { }
    virtual void retrieve_debugger_object_properties(TabDescription const&, u64, WebView::DebuggerObjectScope, OnDebuggerObjectPropertiesReceived) const { }
    virtual void retrieve_debugger_source_positions(TabDescription const&, Web::HTML::ScriptRegistryIdentifier, OnDebuggerSourcePositionsReceived) const { }

    using OnScriptEvaluationComplete = Function<void(ErrorOr<WebView::DebuggerValue>)>;
    virtual void evaluate_javascript(TabDescription const&, String const&, OnScriptEvaluationComplete) const { }

    // Unlike evaluate_javascript(), this completes with what the input threw, or with its parse error, and the page does
    // not hear of it.
    using OnConsoleInputEvaluated = Function<void(ErrorOr<WebView::DebuggerEvaluationResult>)>;
    virtual void evaluate_console_input(TabDescription const&, String const&, OnConsoleInputEvaluated) const { }

    using OnConsoleMessage = Function<void(WebView::ConsoleOutput)>;
    virtual void listen_for_console_messages(TabDescription const&, OnConsoleMessage) const { }
    virtual void stop_listening_for_console_messages(TabDescription const&) const { }
    virtual void start_sending_console_output(TabDescription const&, bool, bool) const { }

    struct NetworkRequestData {
        u64 request_id { 0 };
        String url;
        String method;
        UnixDateTime start_time;
        Vector<HTTP::Header> request_headers;
        ByteBuffer request_body;
        Optional<String> initiator_type;
        String referrer_policy;
        bool is_navigation_request { false };
        Web::Fetch::Infrastructure::RequestPriority priority { Web::Fetch::Infrastructure::RequestPriority::Auto };
    };

    struct NetworkResponseData {
        u64 request_id { 0 };
        u32 status_code { 0 };
        Optional<String> reason_phrase;
        Vector<HTTP::Header> response_headers;
        Requests::CacheState cache_state { Requests::CacheState::NotCached };
    };

    struct NetworkRequestCompleteData {
        u64 request_id { 0 };
        u64 body_size { 0 };
        Requests::RequestTimingInfo timing_info;
    };

    using OnNetworkRequestStarted = Function<void(NetworkRequestData)>;
    using OnNetworkResponseHeadersReceived = Function<void(NetworkResponseData)>;
    using OnNetworkResponseBodyReceived = Function<void(u64 request_id, ByteBuffer data)>;
    using OnNetworkRequestFinished = Function<void(NetworkRequestCompleteData)>;
    virtual void listen_for_network_events(TabDescription const&, OnNetworkRequestStarted, OnNetworkResponseHeadersReceived, OnNetworkResponseBodyReceived, OnNetworkRequestFinished) const { }
    virtual void stop_listening_for_network_events(TabDescription const&) const { }

    using OnNavigationStarted = Function<void(String url)>;
    using OnNavigationFinished = Function<void(String url, String title)>;
    virtual void listen_for_navigation_events(TabDescription const&, OnNavigationStarted, OnNavigationFinished) const { }
    virtual void stop_listening_for_navigation_events(TabDescription const&) const { }

    using OnInspectElementRequest = Function<void(Web::UniqueNodeID)>;
    virtual void listen_for_inspect_element_requests(TabDescription const&, OnInspectElementRequest) const { }
    virtual void stop_listening_for_inspect_element_requests(TabDescription const&) const { }

    virtual void did_connect_devtools_client(TabDescription const&) const { }
    virtual void did_disconnect_devtools_client(TabDescription const&) const { }
    virtual void did_close_devtools_connection() { }
};

}
