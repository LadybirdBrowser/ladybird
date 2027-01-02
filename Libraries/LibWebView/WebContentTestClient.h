/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibIPC/ConnectionToServer.h>
#include <LibWebCommon/Page/PageId.h>
#include <LibWebView/Forward.h>
#include <WebContent/WebContentTestClientEndpoint.h>
#include <WebContent/WebContentTestServerEndpoint.h>

namespace WebView {

// The test-only half of the WebContent protocol. The UI process connects this second transport only when it runs
// tests, so a WebContent process serving a real browsing session cannot send these messages at all.
class WEBVIEW_API WebContentTestClient final
    : public IPC::ConnectionToServer<WebContentTestClientEndpoint, WebContentTestServerEndpoint, WebContentTestClientPageRoutingStub>
    , public WebContentTestClientEndpoint {
    C_OBJECT_ABSTRACT(WebContentTestClient);

public:
    WebContentTestClient(NonnullOwnPtr<IPC::Transport>, WebContentClient&);
    ~WebContentTestClient();

private:
    virtual ErrorOr<OwnPtr<IPC::MessageBuffer>> handle(NonnullOwnPtr<IPC::Message>) override;

    virtual void die() override;

    virtual WebContentTestClientPageStub* page_stub(Web::PageId const&) override;
    virtual void did_expire_cookies_with_time_offset(String host, AK::Duration offset) override;
    virtual void did_spoof_document_origin_for_testing(Web::PageId, Web::HTML::EnvironmentId environment_id, URL::Origin) override;
    virtual void did_store_hsts_policy_for_testing(String domain, AK::Duration max_age, bool include_sub_domains) override;
    virtual void did_request_clear_storage_for_testing(Web::PageId, Web::StorageAPI::StorageEndpointType, Web::HTML::EnvironmentId environment_id) override;
    virtual Messages::WebContentTestClient::DidRequestEchoServerHostnameResponse did_request_echo_server_hostname(Web::PageId page_id) override;
    virtual Messages::WebContentTestClient::DidRequestUiProcessSessionHistoryForTestingResponse did_request_ui_process_session_history_for_testing(Web::PageId page_id) override;
    virtual Messages::WebContentTestClient::DidRequestSiteIsolationProcessTreeForTestingResponse did_request_site_isolation_process_tree_for_testing(Web::PageId page_id) override;
    virtual Messages::WebContentTestClient::DidRequestNowPlayingStateForTestingResponse did_request_now_playing_state_for_testing(Web::PageId page_id) override;
    virtual Messages::WebContentTestClient::DidRequestTabIsPlayingAudioForTestingResponse did_request_tab_is_playing_audio_for_testing(Web::PageId page_id) override;
    virtual Messages::WebContentTestClient::DidRequestTabIsHeardPlayingAudioForTestingResponse did_request_tab_is_heard_playing_audio_for_testing(Web::PageId page_id) override;
    virtual Messages::WebContentTestClient::DidRequestTabIsUsingMicrophoneForTestingResponse did_request_tab_is_using_microphone_for_testing(Web::PageId page_id) override;
    virtual Messages::WebContentTestClient::DidRequestTabIsCapturingAudioForTestingResponse did_request_tab_is_capturing_audio_for_testing(Web::PageId page_id) override;
    virtual Messages::WebContentTestClient::DidRequestTabIsCapturingVideoForTestingResponse did_request_tab_is_capturing_video_for_testing(Web::PageId page_id) override;
    virtual void report_audio_capture_for_testing(Web::PageId page_id, Web::PageId labelled_page_id, bool capturing) override;
    virtual void retire_picture_in_picture_window_for_testing(Web::PageId page_id) override;
    virtual void set_blocks_pop_ups_for_testing(Web::PageId page_id, bool blocks) override;
    virtual Messages::WebContentTestClient::DidRequestTabAudibilityTransitionsForTestingResponse did_request_tab_audibility_transitions_for_testing(Web::PageId page_id) override;
    virtual Messages::WebContentTestClient::DidRequestHasPopulatedDocumentForTestingResponse did_request_has_populated_document_for_testing(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id) override;
    virtual Messages::WebContentTestClient::DidRequestCaptureSessionHistorySnapshotForTestingResponse did_request_capture_session_history_snapshot_for_testing(Web::PageId page_id) override;
    virtual Messages::WebContentTestClient::DidRequestRestoreSessionHistorySnapshotForTestingResponse did_request_restore_session_history_snapshot_for_testing(Web::PageId page_id) override;
    virtual Messages::WebContentTestClient::DidRequestRecordReportedSessionHistoryForTestingResponse did_request_record_reported_session_history_for_testing(Web::PageId page_id) override;
    virtual Messages::WebContentTestClient::DidRequestReportedSessionHistoryForTestingResponse did_request_reported_session_history_for_testing(Web::PageId page_id) override;
    virtual Messages::WebContentTestClient::SetPermissionForTestingResponse set_permission_for_testing(Web::PageId, Web::HTML::CrossProcessId document_id, String name, String state) override;
    virtual void set_next_permission_prompt_outcome_for_testing(Web::PageId, String name, String outcome, bool held) override;
    virtual void set_paste_confirmation_answer_for_testing(Web::PageId, String answer, u32 reads) override;
    virtual void set_system_microphone_authorization_for_testing(Web::PageId, String authorization, String answer, bool held) override;
    virtual void release_system_microphone_answer_for_testing(Web::PageId) override;
    virtual Messages::WebContentTestClient::DidRequestMicrophoneStateForTestingResponse did_request_microphone_state_for_testing(Web::PageId) override;
    virtual void set_system_camera_authorization_for_testing(Web::PageId, String authorization, String answer, bool held) override;
    virtual void release_system_camera_answer_for_testing(Web::PageId) override;
    virtual Messages::WebContentTestClient::DidRequestCameraStateForTestingResponse did_request_camera_state_for_testing(Web::PageId) override;
    virtual void set_next_synthetic_display_capture_selection_for_testing(Web::PageId, ScreenCapture::SyntheticSelection) override;
    virtual void end_display_capture_sources_for_testing(Web::PageId, ScreenCapture::SourceEnd) override;
    virtual void set_display_capture_sources_muted_for_testing(Web::PageId, bool muted) override;
    virtual void resize_display_capture_sources_for_testing(Web::PageId, u32 width, u32 height) override;
    virtual void stop_display_capture_for_testing(Web::PageId) override;
    virtual Messages::WebContentTestClient::DidRequestDisplayCaptureSessionCountForTestingResponse did_request_display_capture_session_count_for_testing(Web::PageId) override;
    virtual Messages::WebContentTestClient::DidRequestDisplaySharingStateForTestingResponse did_request_display_sharing_state_for_testing(Web::PageId) override;
    virtual void set_next_display_capture_choice_for_testing(Web::PageId, ScreenCapture::BrowserPickerAnswerForTesting) override;
    virtual Messages::WebContentTestClient::DidRequestDisplayCaptureChoiceIsOpenForTestingResponse did_request_display_capture_choice_is_open_for_testing(Web::PageId) override;
    virtual void release_held_permission_prompt_for_testing(Web::PageId, u32 waiters) override;
    virtual Messages::WebContentTestClient::AdvancePermissionClockForTestingResponse advance_permission_clock_for_testing(Web::PageId, u64 milliseconds) override;
    virtual Messages::WebContentTestClient::CreateVirtualGamepadResponse create_virtual_gamepad() override;
    virtual void set_virtual_gamepad_button(Web::Gamepad::GamepadHandle handle, i32 button, bool down) override;
    virtual void set_virtual_gamepad_axis(Web::Gamepad::GamepadHandle handle, i32 axis, i16 value) override;
    virtual void disconnect_virtual_gamepad(Web::Gamepad::GamepadHandle handle) override;
    virtual Messages::WebContentTestClient::PumpGamepadEventsResponse pump_gamepad_events() override;
    virtual Messages::WebContentTestClient::GetVirtualGamepadReceivedRumbleEffectsResponse get_virtual_gamepad_received_rumble_effects(Web::Gamepad::GamepadHandle handle) override;

    WebContentClient& m_client;
};

}
