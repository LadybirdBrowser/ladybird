/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebView/CaptureAuthorizer.h>
#include <UI/Qt/Application.h>
#include <UI/Qt/PagePrompts.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/WebContentView.h>

namespace Ladybird {

PagePrompts::PagePrompts(QWidget& host, WebContentView& view, Function<void(Popover&)> place_popover)
    : m_host(host)
    , m_view(view)
    , m_place_popover(AK::move(place_popover))
{
    m_permission_prompts.create_popover = [this](WebView::PermissionPromptRequest const& request) {
        if (on_open)
            on_open();
        auto* popover = new PermissionPromptPopover(&m_host, request);
        popover->update_chrome_style(m_host.palette());
        popover->adjustSize();
        m_place_popover(*popover);
        popover->on_shown = [this, popover, request] {
            m_place_popover(*popover);
            m_view.did_show_permission_prompt(request);
        };
        popover->on_device_chosen = [this, request](ByteString const& device_id) {
            m_view.did_choose_permission_prompt_device(request, device_id);
        };
        popover->on_open_settings = [device = WebView::capture_device_of(request.name)] {
            if (auto* authorizer = Application::the().capture_authorizer(); authorizer && device.has_value())
                authorizer->open_system_settings(*device);
        };
        return popover;
    };

    m_view.on_request_permission = [this](WebView::PermissionPromptRequest const& request, WebView::PermissionPromptCallback on_outcome) {
        // A tab opened in the background, or in a window that was never active, has had nothing hold its prompts yet.
        host_visibility_changed();
        m_permission_prompts.enqueue(request, AK::move(on_outcome));
    };

    m_view.on_cancel_permission_prompt = [this](WebView::PermissionPromptRequest const& request) {
        m_permission_prompts.cancel(request);
    };

    m_view.on_request_passkey_choice = [this](WebView::PasskeyChoiceKind kind, String const& rp_id, Vector<Utf16String> const& options, WebView::PasskeyChoiceCallback on_choice) {
        passkey_popover().show_choice(kind, qstring_from_ak_string(rp_id), options, AK::move(on_choice));
    };

    m_view.on_request_security_key_prompt = [this](WebView::SecurityKeyPromptKind kind, String const& rp_id, ReadonlyBytes qr_code, Function<void()> on_cancel) {
        passkey_popover().show_security_key_prompt(kind, qstring_from_ak_string(rp_id), qr_code, AK::move(on_cancel));
    };

    m_view.on_update_phone_prompt = [this](WebView::PhonePromptState state) {
        if (m_passkey_popover)
            m_passkey_popover->show_phone_state(state);
    };

    m_view.on_request_pin = [this](WebView::PinPromptReason reason, String const& rp_id, Function<void(Optional<String>)> on_pin) {
        passkey_popover().show_pin_prompt(reason, qstring_from_ak_string(rp_id), AK::move(on_pin));
    };

    m_view.on_show_passkey_message = [this](WebView::PasskeyMessage message, String const& rp_id) {
        passkey_popover().show_message(message, qstring_from_ak_string(rp_id));
    };

    m_view.on_dismiss_passkey_prompt = [this] {
        if (m_passkey_popover)
            m_passkey_popover->dismiss();
    };

    m_view.on_request_display_capture_choice = [this](ScreenCapture::SelectionOptions options, URL::Origin const& origin_of_asking_document, auto reply) {
        show_display_source_picker(options, origin_of_asking_document, AK::move(reply));
    };
}

bool PagePrompts::is_asking_user() const
{
    return m_permission_prompts.current() || m_display_source_picker || (m_passkey_popover && m_passkey_popover->is_asking_user());
}

void PagePrompts::withdraw_display_source_picker()
{
    if (!m_display_source_picker)
        return;
    auto* picker = m_display_source_picker.data();
    m_display_source_picker = nullptr;
    picker->withdraw();
    picker->deleteLater();
}

void PagePrompts::show_display_source_picker(ScreenCapture::SelectionOptions options, URL::Origin const& origin_of_asking_document, IPC::Reply<Optional<WebView::DisplayCaptureChoice>> reply)
{
    // NB: The Hub asks for one choice at a time in the whole browser, so a picker that is still up was given up on.
    withdraw_display_source_picker();
    if (on_open)
        on_open();

    // The sources are listed before the picker has a window, which is thus not among them.
    auto requester = DisplaySourcePicker::requester_name(origin_of_asking_document, m_view.permission_origin(), m_view.url().scheme() == "file"sv);
    auto* picker = new DisplaySourcePicker(&m_host, requester, list_display_sources(options));
    picker->update_chrome_style(m_host.palette());
    picker->adjustSize();
    m_place_popover(*picker);
    picker->on_shown = [this, picker] {
        m_place_popover(*picker);
    };
    reply.on_cancelled([this, picker] {
        if (m_display_source_picker == picker)
            withdraw_display_source_picker();
    });
    picker->on_answer = [this, picker, reply = AK::move(reply)](Optional<WebView::DisplayCaptureChoice> choice) {
        if (m_display_source_picker == picker)
            m_display_source_picker = nullptr;
        picker->deleteLater();
        reply(choice);
    };
    m_display_source_picker = picker;

    if (is_host_shown_to_user())
        picker->show();
    else
        picker->suspend();
}

bool PagePrompts::is_host_shown_to_user() const
{
    return m_host.isVisible() && m_host.isActiveWindow();
}

void PagePrompts::host_visibility_changed()
{
    bool is_shown_to_user = is_host_shown_to_user();
    if (is_shown_to_user)
        m_permission_prompts.resume();
    else
        m_permission_prompts.suspend();

    if (m_display_source_picker) {
        if (is_shown_to_user)
            m_display_source_picker->resume();
        else
            m_display_source_picker->suspend();
    }

    if (!m_passkey_popover)
        return;
    if (is_shown_to_user)
        m_passkey_popover->resume();
    else
        m_passkey_popover->suspend();
}

void PagePrompts::update_chrome_style()
{
    if (m_passkey_popover)
        m_passkey_popover->update_chrome_style(m_host.palette());
    if (m_display_source_picker)
        m_display_source_picker->update_chrome_style(m_host.palette());
}

void PagePrompts::did_crash()
{
    m_permission_prompts.ignore_all();
    if (m_passkey_popover)
        m_passkey_popover->abandon();
}

// The steps of a passkey ceremony share one popover, which comes up where a permission prompt does.
PasskeyPopover& PagePrompts::passkey_popover()
{
    if (on_open)
        on_open();
    if (!m_passkey_popover) {
        m_passkey_popover = new PasskeyPopover(&m_host);
        m_passkey_popover->update_chrome_style(m_host.palette());
        m_passkey_popover->on_layout_change = [this] {
            m_place_popover(*m_passkey_popover);
        };
        if (!is_host_shown_to_user())
            m_passkey_popover->suspend();
    }
    return *m_passkey_popover;
}

}
