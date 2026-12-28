/*
 * Copyright (c) 2025-2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWebView/CrashReportOutbox.h>
#include <LibWebView/Forward.h>
#include <LibWebView/PermissionManager.h>
#include <LibWebView/Settings.h>
#include <LibWebView/WebUI.h>

namespace WebView::FFI {

struct SettingsPage;
struct SettingsPageAction;
struct SettingsPageEvent;

}

namespace WebView {

class SettingsUI;

// Tells a settings page of every change to the sites' permissions, whatever made it.
class SettingsUISitePermissionsObserver final : public PermissionManagerObserver {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit SettingsUISitePermissionsObserver(SettingsUI&);
    virtual ~SettingsUISitePermissionsObserver() override;

private:
    virtual void permissions_changed(PermissionManager const&) override;

    SettingsUI& m_settings_ui;
    WeakPtr<PermissionManager> m_manager;
};

// Performs what a page of about:settings or about:welcome asks for. What it asks for is up to Rust.
class WEBVIEW_API SettingsUI final
    : public WebUI
    , public SettingsObserver
    , public CrashReportOutboxObserver {
    WEB_UI(SettingsUI);
    friend class SettingsUISitePermissionsObserver;

public:
    virtual ~SettingsUI() override;

    void default_browser_status_changed(Badge<Application>) { broadcast_settings_change(); }
    void platform_passkeys_did_change();
    void update_website_appearance();

private:
    virtual void register_interfaces() override;
    virtual void received_message(String name, JsonValue data) override;

    virtual void settings_changed(FFI::SettingsChanges const&) override { broadcast_settings_change(); }
    virtual void save_failure_changed() override { broadcast_settings_change(); }
    virtual void crash_reports_changed() override;

    void broadcast_settings_change();
    void receive_event(FFI::SettingsPageEvent const&);
    void perform_action(FFI::SettingsPageAction const&);
    void detect_dns_server(ByteString server, u16 port, ByteString asked);

    FFI::SettingsPage* m_page { nullptr };
    OwnPtr<SettingsUISitePermissionsObserver> m_site_permissions_observer;
    bool m_settings_change_scheduled { false };

    void load_passkeys();
    void send_passkeys();
    void remove_passkey(JsonValue const&);
    // If the page shows the passkeys. They stay hidden until the user asks for them.
    bool m_shows_passkeys { false };
};

}
