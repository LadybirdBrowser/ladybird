/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/Time.h>
#include <AK/WeakPtr.h>
#include <AK/Weakable.h>
#include <LibCore/Forward.h>
#include <LibCore/GeolocationProvider.h>
#include <LibWebView/Forward.h>

struct DBusConnection;
struct DBusMessage;

namespace WebView {

class DBusEventLoopConnection;
struct PortalOwnerChange;

class WEBVIEW_API GeolocationProviderPortal final
    : public Core::GeolocationProvider
    , public Weakable<GeolocationProviderPortal> {
public:
    AK_ALLOC_WITH_KMALLOC;

    static bool should_be_used();
    static void install();

    static ErrorOr<NonnullOwnPtr<GeolocationProviderPortal>> create();
    virtual ~GeolocationProviderPortal() override;

    virtual ErrorOr<RequestId, Core::GeolocationError> request_current_position(SuccessCallback, ErrorCallback) override;
    virtual void cancel_current_position_request(RequestId) override;
    virtual ErrorOr<WatchId, Core::GeolocationError> start_watching_position(SuccessCallback, ErrorCallback) override;
    virtual void stop_watching_position(WatchId) override;

    void set_first_retry_delay_for_testing(AK::Duration delay) { m_first_retry_delay = m_retry_delay = delay; }

private:
    GeolocationProviderPortal() = default;

    // Held by reference while its callback runs, since the callback can cancel it.
    struct PositionRequest : public RefCounted<PositionRequest> {
        PositionRequest(SuccessCallback on_success, ErrorCallback on_error)
            : on_success(move(on_success))
            , on_error(move(on_error))
        {
        }

        SuccessCallback on_success;
        ErrorCallback on_error;
        bool awaits_last_position { false };
    };

    bool connect();
    void drop_connection();
    bool start_session();
    void did_create_session(u64 session_generation, DBusMessage& reply);
    void did_start_session(u64 session_generation, ByteString const& predicted_request_handle, DBusMessage& reply);
    void did_receive_signal(DBusMessage&);
    void did_respond_to_start(DBusMessage&);
    void did_respond_to_closing_start(DBusMessage&);
    void remember_answer_of_user(u32 response);
    void did_update_location(DBusMessage&);
    void did_close_session_from_portal();
    void did_change_portal_owner(PortalOwnerChange const&);
    void restart_session_for_watchers();
    bool put_off_retry_that_may_ask_user();
    void retry_later_for_watchers();
    void deliver(Core::GeolocationCoordinates const&);
    void close_session_if_unused();
    void close_session();
    void fail(Core::GeolocationError);
    bool is_wanted() const { return !m_current_position_requests.is_empty() || !m_watchers.is_empty(); }

    DBusConnection* m_connection { nullptr };
    RefPtr<DBusEventLoopConnection> m_event_loop_connection;
    // The portal's own name on the bus, which every signal acted on has to come from.
    ByteString m_portal_unique_name;

    enum class SessionState : u8 {
        Closed,
        Starting,
        Started,
    };
    SessionState m_session_state { SessionState::Closed };
    // A portal keeps the user's answer, so it doesn't ask again for each session that it starts.
    void set_may_be_asking_user(bool);
    void close_start_request(ByteString const& request_handle, bool may_be_asking_user);
    void report_system_prompt();
    bool m_may_be_asking_user { false };
    // The requests that were given up while the portal may be asking the user. The portal can only close a request that
    // it has replied to, and can keep the dialog open until it replies to that as well.
    HashTable<ByteString> m_start_requests_being_closed;
    bool m_start_has_reply { false };
    bool m_has_reported_system_prompt { false };
    bool m_has_answer_of_user { false };
    // Whether no page has asked for the location since the session was started again for its watchers.
    bool m_session_is_retry { false };
    // Bumped whenever the session closes, so the replies about a session closed since are told apart.
    u64 m_session_generation { 0 };
    u64 m_next_token { 0 };
    ByteString m_session_handle;
    ByteString m_start_request_handle;
    Optional<Core::GeolocationCoordinates> m_last_coordinates;

    // Watchers outlive a failure, so their session is started again after it, each time after twice as long.
    AK::Duration m_first_retry_delay { AK::Duration::from_seconds(5) };
    AK::Duration m_retry_delay { m_first_retry_delay };
    RefPtr<Core::Timer> m_retry_timer;

    HashMap<RequestId, NonnullRefPtr<PositionRequest>> m_current_position_requests;
    HashMap<WatchId, NonnullRefPtr<PositionRequest>> m_watchers;
    RequestId m_next_request_id { 1 };
    WatchId m_next_watch_id { 1 };
};

}
