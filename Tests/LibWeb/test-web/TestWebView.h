/*
 * Copyright (c) 2024-2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include "TestWeb.h"

#include <AK/Badge.h>
#include <AK/RefPtr.h>
#include <LibCore/Forward.h>
#include <LibCore/Promise.h>
#include <LibGfx/Forward.h>
#include <LibWebCommon/PixelUnits.h>
#include <LibWebView/HeadlessWebView.h>

namespace TestWeb {

class TestWebView final : public WebView::HeadlessWebView {
public:
    static NonnullOwnPtr<TestWebView> create(Core::AnonymousBuffer theme, Web::DevicePixelSize window_size);
    static NonnullOwnPtr<TestWebView> create_like(TestWebView const&);

    using ViewImplementation::discard_document;

    void clear_content_blockers();
    void reset_force_dark();
    void reset_line_box_borders();
    void reset_user_style();
    void reset_geolocation_emulated_position();
    void reset_permissions();
    void reset_notifications();
    void reset_extension_test_ui();
    void reset_display_capture_choice();
    void reset_virtual_authenticators();
    void reset_service_workers();
    NonnullRefPtr<Core::Promise<Empty>> reset_state_for_next_test();

    NonnullRefPtr<Core::Promise<RefPtr<Gfx::Bitmap const>>> take_screenshot();

    TestPromise& test_promise() { return *m_test_promise; }
    void reset_test_promise() { m_test_promise = TestPromise::construct(); }
    void on_test_complete(TestCompletion);

private:
    TestWebView(Core::AnonymousBuffer theme, Web::DevicePixelSize viewport_size);

    virtual Web::Clipboard::SystemClipboardItem clipboard_item() const override { return m_clipboard_item; }
    virtual void insert_clipboard_item(Web::Clipboard::SystemClipboardItem item) override { m_clipboard_item = move(item); }

    virtual void did_receive_screenshot(Badge<WebView::ViewImplementation>, Gfx::ShareableBitmap const& screenshot) override;
    RefPtr<Core::Promise<RefPtr<Gfx::Bitmap const>>> m_pending_screenshot;

    Web::Clipboard::SystemClipboardItem m_clipboard_item;

    NonnullRefPtr<TestPromise> m_test_promise;
};

}
