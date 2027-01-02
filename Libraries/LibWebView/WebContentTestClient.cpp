/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <LibMediaCodecs/Limits.h>
#include <LibWebView/Application.h>
#include <LibWebView/CookieJar.h>
#include <LibWebView/DisplayCaptureManager.h>
#include <LibWebView/GamepadManager.h>
#include <LibWebView/HSTSStore.h>
#include <LibWebView/ScreenCaptureServerControlClient.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WebContentTestClient.h>

namespace WebView {

WebContentTestClient::WebContentTestClient(NonnullOwnPtr<IPC::Transport> transport, WebContentClient& client)
    : IPC::ConnectionToServer<WebContentTestClientEndpoint, WebContentTestServerEndpoint, WebContentTestClientPageRoutingStub>(*this, move(transport))
    , m_client(client)
{
}

WebContentTestClient::~WebContentTestClient() = default;

// This transport is separate, so dispatch what the process sent on its main connection before anything from here.
ErrorOr<OwnPtr<IPC::MessageBuffer>> WebContentTestClient::handle(NonnullOwnPtr<IPC::Message> message)
{
    m_client.dispatch_pending_messages();
    return WebContentTestClientEndpoint::Stub::handle(move(message));
}

void WebContentTestClient::die()
{
    // The WebContent process going away is handled by the main connection.
}

WebContentTestClientPageStub* WebContentTestClient::page_stub(Web::PageId const& page_id)
{
    return m_client.page(page_id);
}

void WebContentTestClient::did_expire_cookies_with_time_offset(String host, AK::Duration offset)
{
    m_client.session().cookie_jar->expire_cookies_with_time_offset(host, offset);
}

Messages::WebContentTestClient::SetPermissionForTestingResponse WebContentTestClient::set_permission_for_testing(Web::PageId page_id, Web::HTML::CrossProcessId document_id, String name, String state)
{
    if (auto* page = m_client.page(page_id))
        return page->set_permission_for_testing(document_id, name, state);
    return Web::Permissions::PermissionSnapshot {};
}

void WebContentTestClient::set_next_permission_prompt_outcome_for_testing(Web::PageId page_id, String name, String outcome, bool held)
{
    if (auto* page = m_client.page(page_id))
        page->set_next_permission_prompt_outcome_for_testing(name, outcome, held);
}

void WebContentTestClient::set_paste_confirmation_answer_for_testing(Web::PageId page_id, String answer, u32 reads)
{
    if (auto* page = m_client.page(page_id))
        page->set_paste_confirmation_answer_for_testing(answer, reads);
}

void WebContentTestClient::set_system_microphone_authorization_for_testing(Web::PageId page_id, String authorization, String answer, bool held)
{
    if (auto* page = m_client.page(page_id))
        page->set_system_microphone_authorization_for_testing(authorization, answer, held);
}

void WebContentTestClient::release_system_microphone_answer_for_testing(Web::PageId page_id)
{
    if (auto* page = m_client.page(page_id))
        page->release_system_microphone_answer_for_testing();
}

Messages::WebContentTestClient::DidRequestMicrophoneStateForTestingResponse WebContentTestClient::did_request_microphone_state_for_testing(Web::PageId page_id)
{
    if (auto* page = m_client.page(page_id))
        return page->microphone_state_for_testing();
    return "{}"_string;
}

void WebContentTestClient::set_system_camera_authorization_for_testing(Web::PageId page_id, String authorization, String answer, bool held)
{
    if (auto* page = m_client.page(page_id))
        page->set_system_camera_authorization_for_testing(authorization, answer, held);
}

void WebContentTestClient::release_system_camera_answer_for_testing(Web::PageId page_id)
{
    if (auto* page = m_client.page(page_id))
        page->release_system_camera_answer_for_testing();
}

Messages::WebContentTestClient::DidRequestCameraStateForTestingResponse WebContentTestClient::did_request_camera_state_for_testing(Web::PageId page_id)
{
    if (auto* page = m_client.page(page_id))
        return page->camera_state_for_testing();
    return "{}"_string;
}

void WebContentTestClient::set_next_synthetic_display_capture_selection_for_testing(Web::PageId page_id, ScreenCapture::SyntheticSelection selection)
{
    if (!m_client.page(page_id))
        return;
    if (auto* server = m_client.ensure_screen_capture_server_for_testing())
        server->async_set_next_synthetic_selection(selection);
}

// The page's live sessions are on the server of its process, which Hub forgets them with.
static void for_each_display_capture_session_of_page(WebContentClient& client, Web::PageId page_id, Function<void(ScreenCaptureServerControlClient&, u64 session_id)> const& callback)
{
    auto* page = client.page(page_id);
    auto* server = client.screen_capture_server();
    if (!page || !server)
        return;
    for (auto session_id : DisplayCaptureManager::the().live_sessions_of(*page))
        callback(*server, session_id);
}

void WebContentTestClient::end_display_capture_sources_for_testing(Web::PageId page_id, ScreenCapture::SourceEnd end)
{
    for_each_display_capture_session_of_page(m_client, page_id, [&](auto& server, u64 session_id) {
        server.async_end_synthetic_source(session_id, end);
    });
}

void WebContentTestClient::set_display_capture_sources_muted_for_testing(Web::PageId page_id, bool muted)
{
    for_each_display_capture_session_of_page(m_client, page_id, [&](auto& server, u64 session_id) {
        server.async_set_synthetic_source_muted(session_id, muted);
    });
}

void WebContentTestClient::resize_display_capture_sources_for_testing(Web::PageId page_id, u32 width, u32 height)
{
    // NB: The server takes a size that no frame can have for a mistake of the Browser's, and ends.
    if (width == 0 || height == 0 || Media::video_frame_exceeds_limits(width, height))
        return;
    for_each_display_capture_session_of_page(m_client, page_id, [&](auto& server, u64 session_id) {
        server.async_resize_synthetic_source(session_id, width, height);
    });
}

void WebContentTestClient::stop_display_capture_for_testing(Web::PageId page_id)
{
    auto* page = m_client.page(page_id);
    if (auto* view = page ? page->view_if_exists() : nullptr)
        view->stop_sharing_display();
}

Messages::WebContentTestClient::DidRequestDisplayCaptureSessionCountForTestingResponse WebContentTestClient::did_request_display_capture_session_count_for_testing(Web::PageId page_id)
{
    auto* page = m_client.page(page_id);
    if (!page)
        return 0u;
    return static_cast<u32>(DisplayCaptureManager::the().live_sessions_of(*page).size());
}

static StringView surface_kind_name(ScreenCapture::SurfaceKind kind)
{
    switch (kind) {
    case ScreenCapture::SurfaceKind::Monitor:
        return "monitor"sv;
    case ScreenCapture::SurfaceKind::Window:
        return "window"sv;
    }
    VERIFY_NOT_REACHED();
}

static Optional<ViewImplementation&> tab_view_of_page(WebContentClient& client, Web::PageId page_id)
{
    auto* page = client.page(page_id);
    auto* view = page ? page->view_if_exists() : nullptr;
    if (!view)
        return {};
    return view->tab_view();
}

Messages::WebContentTestClient::DidRequestDisplaySharingStateForTestingResponse WebContentTestClient::did_request_display_sharing_state_for_testing(Web::PageId page_id)
{
    auto tab_view = tab_view_of_page(m_client, page_id);
    if (!tab_view.has_value())
        return "{}"_string;

    JsonArray sources;
    for (auto const& source : tab_view->shared_display_sources())
        sources.must_append(MUST(String::formatted("{}: {}", surface_kind_name(source.kind), source.label)));
    JsonObject state;
    state.set("sharing"sv, tab_view->is_sharing_display());
    state.set("shown"sv, tab_view->tab_indicator_visible(TabIndicator::SharingDisplay));
    state.set("sources"sv, move(sources));
    state.set("keepsTabLoaded"sv, has_flag(tab_view->discard_blockers_of_activity(MonotonicTime::now()), DiscardBlockers::SharingDisplay));
    return state.serialized();
}

// The browser's picker comes up over the tab, whatever document of it asks.
void WebContentTestClient::set_next_display_capture_choice_for_testing(Web::PageId page_id, ScreenCapture::BrowserPickerAnswerForTesting answer)
{
    if (auto tab_view = tab_view_of_page(m_client, page_id); tab_view.has_value())
        tab_view->set_next_display_capture_choice_for_testing(answer);
}

Messages::WebContentTestClient::DidRequestDisplayCaptureChoiceIsOpenForTestingResponse WebContentTestClient::did_request_display_capture_choice_is_open_for_testing(Web::PageId page_id)
{
    auto tab_view = tab_view_of_page(m_client, page_id);
    return tab_view.has_value() && tab_view->display_capture_choice_is_open_for_testing();
}

void WebContentTestClient::release_held_permission_prompt_for_testing(Web::PageId page_id, u32 waiters)
{
    if (auto* page = m_client.page(page_id))
        page->release_held_permission_prompt_for_testing(waiters);
}

Messages::WebContentTestClient::AdvancePermissionClockForTestingResponse WebContentTestClient::advance_permission_clock_for_testing(Web::PageId page_id, u64 milliseconds)
{
    if (auto* page = m_client.page(page_id))
        return page->advance_permission_clock_for_testing(milliseconds);
    return Web::Permissions::PermissionSnapshot {};
}

void WebContentTestClient::did_spoof_document_origin_for_testing(Web::PageId page_id, Web::HTML::EnvironmentId environment_id, URL::Origin origin)
{
    if (auto* page = m_client.page(page_id))
        page->spoof_document_origin_for_testing(environment_id, move(origin));
}

void WebContentTestClient::did_request_clear_storage_for_testing(Web::PageId page_id, Web::StorageAPI::StorageEndpointType storage_endpoint, Web::HTML::EnvironmentId environment_id)
{
    if (auto* page = m_client.page(page_id))
        page->clear_storage_for_testing(storage_endpoint, environment_id);
}

void WebContentTestClient::did_store_hsts_policy_for_testing(String domain, AK::Duration max_age, bool include_sub_domains)
{
    m_client.session().hsts_store->store_policy(domain, { max_age, include_sub_domains });
}

Messages::WebContentTestClient::DidRequestEchoServerHostnameResponse WebContentTestClient::did_request_echo_server_hostname(Web::PageId page_id)
{
    if (auto* page = m_client.page(page_id)) {
        if (auto* view = page->view_if_exists())
            return view->echo_server_hostname();
    }
    return String {};
}

Messages::WebContentTestClient::DidRequestUiProcessSessionHistoryForTestingResponse WebContentTestClient::did_request_ui_process_session_history_for_testing(Web::PageId page_id)
{
    if (auto* page = m_client.page(page_id))
        return page->did_request_ui_process_session_history_for_testing();

    return String {};
}

Messages::WebContentTestClient::DidRequestSiteIsolationProcessTreeForTestingResponse WebContentTestClient::did_request_site_isolation_process_tree_for_testing(Web::PageId page_id)
{
    if (auto* page = m_client.page(page_id))
        return page->did_request_site_isolation_process_tree_for_testing();

    return String {};
}

Messages::WebContentTestClient::DidRequestNowPlayingStateForTestingResponse WebContentTestClient::did_request_now_playing_state_for_testing(Web::PageId page_id)
{
    if (auto* page = m_client.page(page_id))
        return page->did_request_now_playing_state_for_testing();
    return Optional<Web::MediaSession::MediaSessionState> {};
}

Messages::WebContentTestClient::DidRequestTabIsPlayingAudioForTestingResponse WebContentTestClient::did_request_tab_is_playing_audio_for_testing(Web::PageId page_id)
{
    if (auto* page = m_client.page(page_id))
        return page->did_request_tab_is_playing_audio_for_testing();

    return false;
}

Messages::WebContentTestClient::DidRequestTabIsHeardPlayingAudioForTestingResponse WebContentTestClient::did_request_tab_is_heard_playing_audio_for_testing(Web::PageId page_id)
{
    if (auto* page = m_client.page(page_id))
        return page->did_request_tab_is_heard_playing_audio_for_testing();

    return false;
}

Messages::WebContentTestClient::DidRequestTabIsUsingMicrophoneForTestingResponse WebContentTestClient::did_request_tab_is_using_microphone_for_testing(Web::PageId page_id)
{
    if (auto* page = m_client.page(page_id))
        return page->did_request_tab_is_using_microphone_for_testing();

    return false;
}

Messages::WebContentTestClient::DidRequestTabIsCapturingAudioForTestingResponse WebContentTestClient::did_request_tab_is_capturing_audio_for_testing(Web::PageId page_id)
{
    if (auto* page = m_client.page(page_id))
        return page->did_request_tab_is_capturing_audio_for_testing();

    return false;
}

Messages::WebContentTestClient::DidRequestTabIsCapturingVideoForTestingResponse WebContentTestClient::did_request_tab_is_capturing_video_for_testing(Web::PageId page_id)
{
    if (auto* page = m_client.page(page_id))
        return page->did_request_tab_is_capturing_video_for_testing();

    return false;
}

void WebContentTestClient::report_audio_capture_for_testing(Web::PageId page_id, Web::PageId labelled_page_id, bool capturing)
{
    if (auto* page = m_client.page(page_id))
        page->report_audio_capture_for_testing(labelled_page_id, capturing);
}

void WebContentTestClient::retire_picture_in_picture_window_for_testing(Web::PageId page_id)
{
    if (auto* page = m_client.page(page_id))
        page->retire_picture_in_picture_window_for_testing();
}

void WebContentTestClient::set_blocks_pop_ups_for_testing(Web::PageId page_id, bool blocks)
{
    auto* page = m_client.page(page_id);
    if (!page)
        return;
    auto options = Application::the().page_options();
    options.blocks_pop_ups = blocks;
    page->traversable().for_each_hosting_page([&](WebContentPage& hosting_page) {
        hosting_page.async_set_page_options(options);
    });
}

Messages::WebContentTestClient::DidRequestTabAudibilityTransitionsForTestingResponse WebContentTestClient::did_request_tab_audibility_transitions_for_testing(Web::PageId page_id)
{
    if (auto* page = m_client.page(page_id))
        return page->did_request_tab_audibility_transitions_for_testing();

    return Vector<bool> {};
}

Messages::WebContentTestClient::DidRequestHasPopulatedDocumentForTestingResponse WebContentTestClient::did_request_has_populated_document_for_testing(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id)
{
    if (auto* page = m_client.page(page_id))
        return page->did_request_has_populated_document_for_testing(navigable_id);

    return false;
}

Messages::WebContentTestClient::DidRequestCaptureSessionHistorySnapshotForTestingResponse WebContentTestClient::did_request_capture_session_history_snapshot_for_testing(Web::PageId page_id)
{
    if (auto* page = m_client.page(page_id))
        return page->did_request_capture_session_history_snapshot_for_testing();

    return false;
}

Messages::WebContentTestClient::DidRequestRestoreSessionHistorySnapshotForTestingResponse WebContentTestClient::did_request_restore_session_history_snapshot_for_testing(Web::PageId page_id)
{
    if (auto* page = m_client.page(page_id))
        return page->did_request_restore_session_history_snapshot_for_testing();

    return false;
}

Messages::WebContentTestClient::DidRequestRecordReportedSessionHistoryForTestingResponse WebContentTestClient::did_request_record_reported_session_history_for_testing(Web::PageId page_id)
{
    if (auto* page = m_client.page(page_id))
        return page->did_request_record_reported_session_history_for_testing();

    return false;
}

Messages::WebContentTestClient::DidRequestReportedSessionHistoryForTestingResponse WebContentTestClient::did_request_reported_session_history_for_testing(Web::PageId page_id)
{
    if (auto* page = m_client.page(page_id))
        return page->did_request_reported_session_history_for_testing();

    return String {};
}

Messages::WebContentTestClient::CreateVirtualGamepadResponse WebContentTestClient::create_virtual_gamepad()
{
    return GamepadManager::the().create_virtual_gamepad(m_client);
}

void WebContentTestClient::set_virtual_gamepad_button(Web::Gamepad::GamepadHandle handle, i32 button, bool down)
{
    GamepadManager::the().set_virtual_gamepad_button(m_client, handle, button, down);
}

void WebContentTestClient::set_virtual_gamepad_axis(Web::Gamepad::GamepadHandle handle, i32 axis, i16 value)
{
    GamepadManager::the().set_virtual_gamepad_axis(m_client, handle, axis, value);
}

void WebContentTestClient::disconnect_virtual_gamepad(Web::Gamepad::GamepadHandle handle)
{
    GamepadManager::the().disconnect_virtual_gamepad(m_client, handle);
}

Messages::WebContentTestClient::PumpGamepadEventsResponse WebContentTestClient::pump_gamepad_events()
{
    return GamepadManager::the().pump_gamepad_events(m_client);
}

Messages::WebContentTestClient::GetVirtualGamepadReceivedRumbleEffectsResponse WebContentTestClient::get_virtual_gamepad_received_rumble_effects(Web::Gamepad::GamepadHandle handle)
{
    auto& gamepad_manager = GamepadManager::the();
    return { gamepad_manager.virtual_gamepad_received_rumble_effects(m_client, handle), gamepad_manager.virtual_gamepad_received_trigger_rumble_effects(m_client, handle) };
}

}
