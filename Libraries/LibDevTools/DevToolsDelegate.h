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
#include <LibCompositing/Types.h>
#include <LibCompositing/UIOverlays.h>
#include <LibDevTools/Forward.h>
#include <LibGfx/Point.h>
#include <LibGfx/Rect.h>
#include <LibGfx/Size.h>
#include <LibHTTP/Cookie/Cookie.h>
#include <LibHTTP/Header.h>
#include <LibRequests/CacheState.h>
#include <LibRequests/NetworkError.h>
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

using ViewID = u64;

struct TabDescription {
    ViewID id { 0 };
    String title;
    String url;
};

struct CSSProperty {
    String name;
    bool is_inherited { false };
};

class DEVTOOLS_API DevToolsDelegate {
public:
    virtual ~DevToolsDelegate() = default;

    virtual Optional<String> extension_id_for_source(StringView) const { return {}; }
    virtual Vector<TabDescription> tab_list() const { return {}; }
    virtual Vector<CSSProperty> css_property_list() const { return {}; }

    struct TargetProcess {
        i64 process_id { 0 };
        // Whether the process may do more than one for a website, such as that of an about: page.
        bool is_privileged { false };
    };
    // Nothing if there is no such tab, or no process for it.
    virtual Optional<TargetProcess> target_process(ViewID) const { return {}; }

    virtual void navigate_tab(ViewID, String const&) const { }
    virtual void reload_tab(ViewID, bool bypass_cache) const { (void)bypass_cache; }
    virtual void traverse_the_history_by_delta(ViewID, int) const { }

    // What the client has the browser keep for a site. Clients decide what is in it.
    virtual String saved_site_state(ViewID, String const&) const { return {}; }
    virtual ErrorOr<void> save_site_state(ViewID, String const&, String const&) const { return {}; }

    virtual Vector<HTTP::Cookie::Cookie> cookies(ViewID) const { return {}; }
    virtual ErrorOr<void> set_cookie(ViewID, Optional<HTTP::Cookie::Cookie>, HTTP::Cookie::Cookie) const { return {}; }
    virtual void delete_cookies(ViewID, Vector<HTTP::Cookie::Cookie>) const { }
    using OnHostCookieChange = Function<void(Vector<HTTP::Cookie::Cookie>)>;
    virtual void listen_for_host_cookie_changes(ViewID, OnHostCookieChange) const { }
    virtual void stop_listening_for_host_cookie_changes(ViewID) const { }

    struct StorageItem {
        String name;
        String value;
    };

    using OnStorageItemsReceived = Function<void(ErrorOr<Vector<StorageItem>>)>;
    virtual void inspect_storage(ViewID, Web::StorageAPI::StorageEndpointType, OnStorageItemsReceived) const { }
    virtual ErrorOr<Optional<String>> set_storage_item(ViewID, Web::StorageAPI::StorageEndpointType, String const&, String const&, String const&) const { return Optional<String> {}; }
    virtual ErrorOr<Optional<String>> remove_storage_item(ViewID, Web::StorageAPI::StorageEndpointType, String const&, String const&) const { return Optional<String> {}; }
    virtual ErrorOr<void> clear_storage(ViewID, Web::StorageAPI::StorageEndpointType, String const&) const { return {}; }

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
    virtual u64 add_storage_change_listener(ViewID, OnStorageChange) const { return 0; }
    virtual void remove_storage_change_listener(ViewID, u64) const { }

    using OnIndexedDBInspectionComplete = Function<void(ErrorOr<JsonObject>)>;
    virtual void inspect_indexed_database_storage(ViewID, OnIndexedDBInspectionComplete) const { }
    virtual void inspect_indexed_database_objects(ViewID, String const&, Optional<JsonArray>, JsonObject, OnIndexedDBInspectionComplete) const { }
    virtual void delete_indexed_database(ViewID, String const&, String const&, OnIndexedDBInspectionComplete) const { }
    virtual void clear_indexed_database_object_store(ViewID, String const&, String const&, OnIndexedDBInspectionComplete) const { }
    virtual void delete_indexed_database_record(ViewID, String const&, String const&, OnIndexedDBInspectionComplete) const { }
    using OnIndexedDatabaseChange = Function<void(JsonObject)>;
    virtual u64 add_indexed_database_change_listener(ViewID, OnIndexedDatabaseChange) const { return 0; }
    virtual void remove_indexed_database_change_listener(ViewID, u64) const { }

    using OnAccessibilityTreeInspectionComplete = Function<void(ErrorOr<JsonValue>)>;
    virtual void inspect_accessibility_tree(ViewID, OnAccessibilityTreeInspectionComplete) const { }

    using OnDOMNodePropertiesReceived = Function<void(WebView::DOMNodeProperties)>;
    virtual void inspect_dom_node(ViewID, WebView::DOMNodeProperties::Type, Web::UniqueNodeID, Optional<Web::CSS::PseudoElement>, JsonObject options, OnDOMNodePropertiesReceived) const { (void)options; }
    virtual void clear_inspected_dom_node(ViewID) const { }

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
    virtual void start_node_picker(ViewID, OnNodePickerEvent) const { }
    virtual void stop_node_picker(ViewID) const { }
    virtual void clear_node_picker(ViewID) const { }

    struct PointPickerEvent {
        NodePickerEvent::Type type;
        // In the device pixels of the viewport, or nothing where the pointer left it.
        Optional<Gfx::IntPoint> position;
    };

    // Takes the place of the node picker, and the node picker of it.
    using OnPointPickerEvent = Function<void(PointPickerEvent)>;
    virtual void start_point_picker(ViewID, OnPointPickerEvent) const { }
    virtual void stop_point_picker(ViewID) const { }

    struct CompositorLayersOptions {
        Vector<u64> hidden_layer_ids;
        Vector<u64> selected_layer_ids;
        Optional<u64> hovered_layer_id;
        bool shows_borders { false };
        bool shows_tiles { false };
        bool flashes_rastered_tiles { false };
        Vector<Compositing::CompositorLayerName> layer_names;
    };
    using OnCompositorLayers = Function<void(Compositing::CompositorLayersDescription const&)>;
    // The options last as long as the listener.
    virtual void listen_for_compositor_layers(ViewID, OnCompositorLayers) const { }
    virtual void stop_listening_for_compositor_layers(ViewID) const { }
    virtual void set_compositor_layers_options(ViewID, CompositorLayersOptions) const { }
    virtual void reset_compositor_layer_raster_counts(ViewID) const { }

    struct CompositorLayerPicture {
        // The part of the layer that the picture shows, in the pixels of the layer.
        Gfx::IntRect rect;
        Gfx::IntSize size;
        String png_as_base64;
    };
    // Nothing where the layer is gone, or holds nothing.
    using OnCompositorLayerPicture = Function<void(ErrorOr<Optional<CompositorLayerPicture>>)>;
    virtual void take_compositor_layer_picture(ViewID, u64, u32, OnCompositorLayerPicture) const { }

    using OnGridLayoutsReceived = Function<void(JsonArray)>;
    using OnCurrentGridReceived = Function<void(Optional<JsonObject>)>;
    using OnCurrentFlexboxReceived = Function<void(Optional<JsonObject>)>;
    virtual void inspect_grid_layouts(ViewID, Web::UniqueNodeID, OnGridLayoutsReceived) const { }
    virtual void inspect_current_grid(ViewID, Web::UniqueNodeID, OnCurrentGridReceived) const { }
    virtual void inspect_current_flexbox(ViewID, Web::UniqueNodeID, bool, OnCurrentFlexboxReceived) const { }

    virtual void highlight_dom_node(ViewID, Web::UniqueNodeID, Optional<Web::CSS::PseudoElement>) const { }
    virtual void clear_highlighted_dom_node(ViewID) const { }
    virtual void highlight_flexbox(ViewID, Web::UniqueNodeID, JsonValue) const { }
    virtual void clear_flexbox_highlight(ViewID, Web::UniqueNodeID) const { }
    virtual void highlight_grid(ViewID, Web::UniqueNodeID, JsonValue) const { }
    virtual void clear_grid_highlight(ViewID, Web::UniqueNodeID) const { }

    // A request about the DOM or the style rules of the page, and its answer, which are both JSON objects. The answer has
    // the member "error" alone where the request has none.
    using OnRequestAnswered = Function<void(ErrorOr<String>)>;
    virtual void answer_request(ViewID, String const&, OnRequestAnswered) const { }

    // The changes to the DOM since the last ones, as a JSON array.
    using OnDOMChangesReceived = Function<void(String)>;
    virtual void listen_for_dom_changes(ViewID, OnDOMChangesReceived) const { }
    virtual void stop_listening_for_dom_changes(ViewID) const { }

    using OnDOMNodeHTMLReceived = Function<void(ErrorOr<String>)>;
    using OnDOMNodeEditComplete = Function<void(ErrorOr<Web::UniqueNodeID>)>;
    virtual void get_dom_node_inner_html(ViewID, Web::UniqueNodeID, OnDOMNodeHTMLReceived) const { }
    virtual void get_dom_node_outer_html(ViewID, Web::UniqueNodeID, OnDOMNodeHTMLReceived) const { }
    virtual void set_dom_node_outer_html(ViewID, Web::UniqueNodeID, String const&, OnDOMNodeEditComplete) const { }
    virtual void set_dom_node_text(ViewID, Web::UniqueNodeID, String const&, OnDOMNodeEditComplete) const { }
    virtual void set_dom_node_tag(ViewID, Web::UniqueNodeID, Utf16FlyString const&, OnDOMNodeEditComplete) const { }
    virtual void add_dom_node_attributes(ViewID, Web::UniqueNodeID, ReadonlySpan<WebView::Attribute>, OnDOMNodeEditComplete) const { }
    virtual void replace_dom_node_attribute(ViewID, Web::UniqueNodeID, Utf16FlyString const&, ReadonlySpan<WebView::Attribute>, OnDOMNodeEditComplete) const { }
    virtual void create_child_element(ViewID, Web::UniqueNodeID, OnDOMNodeEditComplete) const { }
    virtual void insert_dom_node_before(ViewID, Web::UniqueNodeID, Web::UniqueNodeID, Optional<Web::UniqueNodeID>, OnDOMNodeEditComplete) const { }
    virtual void clone_dom_node(ViewID, Web::UniqueNodeID, OnDOMNodeEditComplete) const { }
    virtual void remove_dom_node(ViewID, Web::UniqueNodeID, OnDOMNodeEditComplete) const { }

    using OnResolvedURLReceived = Function<void(ErrorOr<String>)>;
    virtual void resolve_dom_node_url(ViewID, Optional<Web::UniqueNodeID>, String const&, OnResolvedURLReceived) const { }

    struct ConsoleInputCompletion {
        // No matches at all, rather than an empty list, means the input doesn't end in a name to complete.
        Optional<Vector<String>> matches;
        String match_prop;
    };
    using OnConsoleInputCompleted = Function<void(ErrorOr<ConsoleInputCompletion>)>;
    virtual void complete_console_input(ViewID, String const&, OnConsoleInputCompleted on_complete) const { on_complete(ConsoleInputCompletion {}); }

    using OnStyleSheetsReceived = Function<void(ErrorOr<Vector<Web::CSS::StyleSheetIdentifier>>)>;
    using OnStyleSheetSourceReceived = Function<void(Utf16String)>;
    virtual void retrieve_style_sheets(ViewID, OnStyleSheetsReceived) const { }
    virtual void retrieve_style_sheet_source(ViewID, Web::CSS::StyleSheetIdentifier const&, OnStyleSheetSourceReceived) const { }

    using OnSourcesReceived = Function<void(ErrorOr<Vector<Web::HTML::ScriptRegistryDescription>>)>;
    using OnSourceReceived = Function<void(ErrorOr<Web::HTML::ScriptRegistryContent>)>;
    using OnSourceAvailable = Function<void(Web::HTML::ScriptRegistryDescription)>;
    virtual void retrieve_sources(ViewID, OnSourcesReceived) const { }
    virtual void retrieve_source(ViewID, Web::HTML::ScriptRegistryIdentifier, OnSourceReceived) const { }
    virtual void listen_for_sources(ViewID, OnSourceAvailable) const { }
    virtual void stop_listening_for_sources(ViewID) const { }

    using OnDebuggerPaused = Function<void(WebView::DebuggerPause)>;
    using OnDebuggerResumed = Function<void()>;
    using OnDebuggerBreakpointOperationComplete = Function<void(ErrorOr<void>)>;
    using OnDebuggerEnvironmentsReceived = Function<void(ErrorOr<Vector<WebView::DebuggerEnvironment>>)>;
    using OnDebuggerEvaluationComplete = Function<void(ErrorOr<WebView::DebuggerEvaluationResult, String>)>;
    using OnDebuggerObjectPropertiesReceived = Function<void(ErrorOr<WebView::DebuggerObjectProperties, String>)>;
    using OnDebuggerSourcePositionsReceived = Function<void(ErrorOr<Vector<WebView::DebuggerSourcePosition>>)>;
    virtual void attach_debugger(ViewID, OnDebuggerPaused, OnDebuggerResumed) const { }
    virtual void configure_debugger(ViewID, WebView::DebuggerConfiguration) const { }
    virtual void detach_debugger(ViewID) const { }
    virtual void interrupt_debugger(ViewID) const { }
    virtual void resume_debugger(ViewID, WebView::DebuggerResumeMode) const { }
    virtual void update_debugger_blackboxing(ViewID, Utf16String, Vector<WebView::DebuggerBlackboxRange>, WebView::DebuggerBlackboxingOperation) const { }
    virtual void set_debugger_breakpoint(ViewID, WebView::DebuggerBreakpointLocation, WebView::DebuggerBreakpointOptions, OnDebuggerBreakpointOperationComplete) const { }
    virtual void remove_debugger_breakpoint(ViewID, WebView::DebuggerBreakpointLocation, OnDebuggerBreakpointOperationComplete) const { }
    virtual void retrieve_debugger_environments(ViewID, u64, OnDebuggerEnvironmentsReceived) const { }
    virtual void evaluate_javascript_in_debugger_frame(ViewID, u64, String const&, OnDebuggerEvaluationComplete) const { }
    virtual void retrieve_debugger_object_properties(ViewID, u64, WebView::DebuggerObjectScope, OnDebuggerObjectPropertiesReceived) const { }
    virtual void retrieve_debugger_source_positions(ViewID, Web::HTML::ScriptRegistryIdentifier, OnDebuggerSourcePositionsReceived) const { }

    using OnScriptEvaluationComplete = Function<void(ErrorOr<WebView::DebuggerValue>)>;
    virtual void evaluate_javascript(ViewID, String const&, OnScriptEvaluationComplete) const { }

    // Unlike evaluate_javascript(), this completes with what the input threw, or with its parse error, and the page does
    // not hear of it.
    using OnConsoleInputEvaluated = Function<void(ErrorOr<WebView::DebuggerEvaluationResult>)>;
    virtual void evaluate_console_input(ViewID, String const&, OnConsoleInputEvaluated) const { }

    using OnConsoleMessage = Function<void(WebView::ConsoleOutput)>;
    virtual void listen_for_console_messages(ViewID, OnConsoleMessage) const { }
    virtual void stop_listening_for_console_messages(ViewID) const { }
    virtual void start_sending_console_output(ViewID, bool, bool) const { }

    struct NetworkRequestData {
        u64 request_id { 0 };
        String url;
        // One code point for each byte, as a method is no text.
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
        Optional<Requests::NetworkError> network_error {};
    };

    using OnNetworkRequestStarted = Function<void(NetworkRequestData)>;
    using OnNetworkResponseHeadersReceived = Function<void(NetworkResponseData)>;
    using OnNetworkResponseBodyReceived = Function<void(u64 request_id, ByteBuffer data)>;
    using OnNetworkRequestFinished = Function<void(NetworkRequestCompleteData)>;
    virtual void listen_for_network_events(ViewID, OnNetworkRequestStarted, OnNetworkResponseHeadersReceived, OnNetworkResponseBodyReceived, OnNetworkRequestFinished) const { }
    virtual void stop_listening_for_network_events(ViewID) const { }

    using OnNavigationStarted = Function<void(String url)>;
    using OnNavigationFinished = Function<void(String url, String title)>;
    virtual void listen_for_navigation_events(ViewID, OnNavigationStarted, OnNavigationFinished) const { }
    virtual void stop_listening_for_navigation_events(ViewID) const { }

    using OnInspectElementRequest = Function<void(Web::UniqueNodeID)>;
    virtual void listen_for_inspect_element_requests(ViewID, OnInspectElementRequest) const { }
    virtual void stop_listening_for_inspect_element_requests(ViewID) const { }

    virtual void did_connect_devtools_client(ViewID) const { }
    virtual void did_disconnect_devtools_client(ViewID) const { }
    virtual void did_close_devtools_connection() { }
};

}
