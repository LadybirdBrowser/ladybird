/*
 * Copyright (c) 2024-2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "TestWebView.h"

#include "Application.h"

#include <LibCore/AnonymousBuffer.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/ShareableBitmap.h>
#include <LibWebView/Application.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/NotificationManager.h>
#include <LibWebView/Passkeys.h>
#include <LibWebView/PermissionManager.h>
#include <LibWebView/RecordingNotificationBackend.h>
#include <LibWebView/ServiceWorkerRegistry.h>
#include <LibWebView/WebContentPage.h>

namespace TestWeb {

NonnullOwnPtr<TestWebView> TestWebView::create(Core::AnonymousBuffer theme, Web::DevicePixelSize window_size)
{
    auto view = adopt_own(*new TestWebView(move(theme), window_size));
    MUST(view->initialize_tab(Web::HTML::VisibilityState::Visible));

    return view;
}

TestWebView::TestWebView(Core::AnonymousBuffer theme, Web::DevicePixelSize viewport_size)
    : WebView::HeadlessWebView(move(theme), viewport_size)
    , m_test_promise(TestPromise::construct())
{
}

void TestWebView::clear_content_blockers()
{
    page().client().async_set_content_blockers({}, 0);
}

// Force-dark rides on the navigable, so a test that turns it on leaves it on for whatever runs next in this view.
void TestWebView::reset_force_dark()
{
    debug_request("set-force-dark"sv, "off"sv);
}

// Same story as force-dark above: the flag lives on the navigable and would otherwise outlive the test that set it.
void TestWebView::reset_line_box_borders()
{
    WebView::Application::the().send_page_options(page());
}

// The user style lives on the page too, so one that a test sets would otherwise style every test after it in this view.
void TestWebView::reset_user_style()
{
    debug_request("clear-user-style"sv);
}

// The emulated position lives on the page, so a test that moves it would otherwise hand its position to the next test.
void TestWebView::reset_geolocation_emulated_position()
{
    geolocation_settings_changed();
}

void TestWebView::grant_microphone(URL::Origin const& origin)
{
    session().permission_manager->set_decision(Web::Permissions::PermissionName::Microphone, origin, WebView::PermissionDecision::Allow);
}

// Permissions live in the UI process, and outlive the test that changed them. Each test has an origin of its own, and
// tests run concurrently, so only this test's origin is reset.
void TestWebView::reset_permissions()
{
    session().permission_manager->reset_origin(url().origin());
    reset_permission_prompts_for_testing();
}

// A test's virtual authenticators live in the UI process, and would otherwise answer the ceremonies of the next test in
// this view.
void TestWebView::reset_virtual_authenticators()
{
    WebView::Passkeys::remove_virtual_authenticators_of_view(view_id());
}

// A test's notifications live in the UI process, keyed by a page id the next test in this view gets too, so they may
// not reach the next test.
void TestWebView::reset_notifications()
{
    WebView::NotificationManager::the().reset_page_for_testing(page());
    if (auto* recording_backend = WebView::NotificationManager::the().backend().as_recording_backend())
        recording_backend->forget_page(page().id());
}

void TestWebView::reset_extension_test_ui()
{
    // Tests reuse this view. A popup left open by one test belongs to its tab, even after the document is gone.
    Application::the().close_extension_popup(view_id());

    // A test that plays the UI of windows for extensions leaves its windows and its question for the next request here.
    WebView::ExtensionTabs::reset_test_ui_for_testing(*this);
}

// What a test has the browser's picker answer lives in this process, and would otherwise answer the next test's request.
void TestWebView::reset_display_capture_choice()
{
    reset_display_capture_choice_for_testing();
}

// Tests run concurrently, each with an origin of its own, so only the registrations of this test's top-level origin are
// cleared.
void TestWebView::reset_service_workers()
{
    session().service_worker_registry->clear_registrations_for_testing(url().origin());
}

NonnullRefPtr<Core::Promise<Empty>> TestWebView::reset_state_for_next_test()
{
    return WebView::ViewImplementation::reset_state_for_testing();
}

NonnullRefPtr<Core::Promise<RefPtr<Gfx::Bitmap const>>> TestWebView::take_screenshot()
{
    VERIFY(!m_pending_screenshot);

    m_pending_screenshot = Core::Promise<RefPtr<Gfx::Bitmap const>>::construct();
    // A scrolled test's screenshot starts at the viewport, as the screenshots its references were made from did.
    page().async_take_document_screenshot(request_screenshot_of_page(), true);

    return *m_pending_screenshot;
}

void TestWebView::did_receive_screenshot(Badge<WebView::ViewImplementation>, Gfx::ShareableBitmap const& screenshot)
{
    // NOTE: The screenshot may arrive after a timeout already completed the test and cleared m_pending_screenshot.
    if (!m_pending_screenshot)
        return;

    auto pending_screenshot = move(m_pending_screenshot);
    pending_screenshot->resolve(screenshot.bitmap());
}

void TestWebView::on_test_complete(TestCompletion completion)
{
    m_pending_screenshot.clear();
    m_pending_dialog = Web::PendingDialog::None;
    m_pending_prompt_text.clear();
    m_is_fullscreen = Web::ViewportIsFullscreen::No;

    set_device_pixel_ratio_for_testing(page(), 1.0);

    m_test_promise->resolve(move(completion));
}

}
