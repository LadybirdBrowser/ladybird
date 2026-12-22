/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/Weakable.h>
#include <LibCore/ImmutableBytes.h>
#include <LibFetch/Fetch/Engine/BodyPresentation.h>
#include <LibFetch/Fetch/Engine/FetchByteChannel.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibFetch/ServiceWorker/FetchEventTypes.h>
#include <LibIPC/ChannelEnd.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

class ServiceWorkerResponseBodySinkEndpoint;

namespace WebView {

class FetchController;

// The preload of a navigation that a registration with navigation preload enabled controls. The preload delivers the
// body of its response through a channel, only as far as the body's reader allows.
class WEBVIEW_API ServiceWorkerNavigationPreload final
    : public RefCounted<ServiceWorkerNavigationPreload>
    , public Weakable<ServiceWorkerNavigationPreload> {
public:
    // The response is none for a network error, and the body is none for a null body.
    using OnResponse = Function<void(Optional<Web::ServiceWorker::FetchEventResponse>, Optional<IPC::ChannelEnd<ServiceWorkerResponseBodySinkEndpoint>> body)>;

    // The steps for the response run at most once, and the steps for the end of the preload once, unless the preload is
    // cancelled first.
    static NonnullRefPtr<ServiceWorkerNavigationPreload> start(BrowsingSession&, Web::Fetch::Infrastructure::Request const&, NavigationFrame, ByteString const& header_value, OnResponse, Function<void()> on_finished);

    ~ServiceWorkerNavigationPreload();

    void cancel();

private:
    class Connection;
    class ChannelWaiter;

    ServiceWorkerNavigationPreload(OnResponse, Function<void()> on_finished);

    void process_response(NonnullRefPtr<Web::Fetch::Infrastructure::Response const>, Web::Fetch::Engine::LocalBodyPresentation);
    void allow_delivery_up_to(u64 total_byte_count);
    void reader_went_away();
    void deliver();
    void deliver_what_the_reader_allows();
    void end_body(bool succeeded);
    void finish();
    void stop();

    OnResponse m_on_response;
    Function<void()> m_on_finished;
    RefPtr<FetchController> m_fetch;
    RefPtr<Web::Fetch::Infrastructure::Response const> m_response;

    RefPtr<Connection> m_connection;
    Optional<Core::ImmutableBytes> m_whole_body;
    RefPtr<Web::Fetch::Engine::FetchByteChannel> m_body_channel;
    RefPtr<ChannelWaiter> m_channel_waiter;
    Optional<Web::Fetch::Engine::WakeTicket> m_armed_waiter;

    u64 m_allowed_byte_count { 0 };
    u64 m_delivered_byte_count { 0 };
    bool m_delivering { false };
    bool m_deliver_again { false };
    bool m_reader_was_told_the_end { false };
    bool m_finished { false };
};

}
