/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Types.h>
#include <AK/Vector.h>
#include <LibDevTools/Actor.h>
#include <LibDevTools/DevToolsDelegate.h>
#include <LibDevTools/Forward.h>
#include <LibWebCommon/Forward.h>
#include <LibWebView/Forward.h>

namespace DevTools {

class DEVTOOLS_API FrameActor final : public Actor {
public:
    static constexpr auto base_name = "frame"sv;

    static NonnullRefPtr<FrameActor> create(DevToolsServer&, String name, WeakPtr<TabActor>, WeakPtr<WatcherActor>, CSSPropertiesActor&, ConsoleActor&, InspectorActor&, StyleSheetsActor&, ThreadActor&, AccessibilityActor&);
    virtual ~FrameActor() override;

    void send_frame_update_message();
    void send_source_resource_available_message();
    void send_source_resource_available_message(Web::HTML::ScriptRegistryDescription const&);
    void send_thread_state_resource_available_message(JsonObject);
    void set_pending_navigation_document_events_after_target_switch(String const& url, String const& title);
    void stop_listening();
    void take_network_events_from(FrameActor& previous_target);

    JsonObject serialize_target() const;

private:
    FrameActor(DevToolsServer&, String name, WeakPtr<TabActor>, WeakPtr<WatcherActor>, CSSPropertiesActor&, ConsoleActor&, InspectorActor&, StyleSheetsActor&, ThreadActor&, AccessibilityActor&);

    void style_sheets_available(JsonObject& response, Vector<Web::CSS::StyleSheetIdentifier> style_sheets);

    virtual void handle_message(Message const&) override;

    void on_console_message(WebView::ConsoleOutput);

    void on_network_request_started(DevToolsDelegate::NetworkRequestData);
    void on_network_response_headers_received(DevToolsDelegate::NetworkResponseData);
    void on_network_response_body_received(u64 request_id, ByteBuffer data);
    void on_network_request_finished(DevToolsDelegate::NetworkRequestCompleteData);

    void on_navigation_started(String url);
    void on_navigation_finished(String url, String title);
    void schedule_target_switch();
    void send_document_event(StringView name, String const& url, Optional<StringView> title = {});
    void send_pending_navigation_document_events_after_target_switch();

    struct PendingNavigationDocumentEvents {
        String url;
        String title;
    };

    WeakPtr<TabActor> m_tab;
    WeakPtr<WatcherActor> m_watcher;

    WeakPtr<CSSPropertiesActor> m_css_properties;
    WeakPtr<ConsoleActor> m_console;
    WeakPtr<InspectorActor> m_inspector;
    WeakPtr<StyleSheetsActor> m_style_sheets;
    WeakPtr<ThreadActor> m_thread;
    WeakPtr<AccessibilityActor> m_accessibility;

    Optional<PendingNavigationDocumentEvents> m_finished_navigation;
    Optional<PendingNavigationDocumentEvents> m_pending_navigation_document_events_after_target_switch;
    HashMap<u64, NonnullRefPtr<NetworkEventActor>> m_network_events;
    bool m_is_listening { false };
};

}
