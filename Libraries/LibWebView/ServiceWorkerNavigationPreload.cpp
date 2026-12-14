/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/TemporaryChange.h>
#include <LibFetch/ServiceWorker/ServiceWorkerResponseBodySinkEndpoint.h>
#include <LibFetch/ServiceWorker/ServiceWorkerResponseBodySourceEndpoint.h>
#include <LibHTTP/HeaderList.h>
#include <LibIPC/ConnectionFromClient.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/FetchController.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/ServiceWorkerNavigationPreload.h>

namespace WebView {

class ServiceWorkerNavigationPreload::Connection final
    : public IPC::ConnectionFromClient<ServiceWorkerResponseBodySinkEndpoint, ServiceWorkerResponseBodySourceEndpoint> {
    C_OBJECT_ABSTRACT(Connection);

public:
    Connection(NonnullOwnPtr<IPC::Transport> transport, ServiceWorkerNavigationPreload& preload)
        : IPC::ConnectionFromClient<ServiceWorkerResponseBodySinkEndpoint, ServiceWorkerResponseBodySourceEndpoint>(*this, move(transport), 1)
        , m_preload(preload)
    {
    }

    void forget_preload() { m_preload = nullptr; }

private:
    virtual void die() override
    {
        if (auto preload = m_preload.strong_ref())
            preload->reader_went_away();
    }

    virtual void allow_delivery_up_to(u64 total_byte_count) override
    {
        if (auto preload = m_preload.strong_ref())
            preload->allow_delivery_up_to(total_byte_count);
    }

    WeakPtr<ServiceWorkerNavigationPreload> m_preload;
};

class ServiceWorkerNavigationPreload::ChannelWaiter final : public Web::Fetch::Engine::FetchByteChannelConsumerSink {
public:
    explicit ChannelWaiter(ServiceWorkerNavigationPreload& preload)
        : m_preload(preload)
    {
    }

    virtual void wake(Web::Fetch::Engine::WakeTicket) override
    {
        if (auto preload = m_preload.strong_ref())
            preload->deliver();
    }

private:
    WeakPtr<ServiceWorkerNavigationPreload> m_preload;
};

// https://w3c.github.io/ServiceWorker/#on-fetch-request-algorithm
NonnullRefPtr<ServiceWorkerNavigationPreload> ServiceWorkerNavigationPreload::start(BrowsingSession& session, Web::Fetch::Infrastructure::Request const& request, NavigationFrame frame, ByteString const& header_value, OnResponse on_response, Function<void()> on_finished)
{
    using Request = Web::Fetch::Infrastructure::Request;

    // 15.1.1. Let preloadRequest be the result of cloning the request request.
    auto preload_request = request.clone();

    // 15.1.2. Let preloadRequestHeaders be preloadRequest's header list.
    auto preload_request_headers = preload_request->header_list();

    // 15.1.3. Let preloadResponseObject be a new Response object associated with a new Headers object whose guard is
    //         "immutable".
    // NB: The service worker's process creates the object once there is a response to associate it with.

    // 15.1.4. Append to preloadRequestHeaders a new header whose name is `Service-Worker-Navigation-Preload` and value
    //         is registration's navigation preload header value.
    preload_request_headers->append(HTTP::Header { .name = "Service-Worker-Navigation-Preload"sv, .value = header_value });

    // 15.1.5. Set preloadRequest's service-workers mode to "none".
    preload_request->set_service_workers_mode(Request::ServiceWorkersMode::None);

    // 15.1.6. Let preloadFetchController be null.
    // 15.1.7. Run the following substeps in parallel, but abort when fetchController's state is "terminated" or
    //         "aborted":
    //         1. Set preloadFetchController to the result of fetching preloadRequest.
    // NB: The owner of the preload cancels it when the navigation's fetch is stopped.
    auto content_blocking = Application::the().content_blocking_enabled() ? NetworkLoader::ContentBlocking::Enabled : NetworkLoader::ContentBlocking::Disabled;
    auto network_loader = NetworkLoader::create(NetworkLoader::client_provider_for(session, {}, frame), content_blocking, MayReadLocalFile::No);

    auto preload = adopt_ref(*new ServiceWorkerNavigationPreload(move(on_response), move(on_finished)));
    auto weak_preload = preload->make_weak_ptr();
    preload->m_fetch = WebView::fetch(session, preload_request, move(network_loader), FetchController::ResponseBody::Delivered, FetchController::ManualRedirects::NotProcessed,
        {
            .process_response = [weak_preload](auto response, auto body) {
                if (auto preload = weak_preload.strong_ref())
                    preload->process_response(move(response), move(body)); },
            .on_violation = {},
            .on_transport_activity = {},
        });
    return preload;
}

ServiceWorkerNavigationPreload::ServiceWorkerNavigationPreload(OnResponse on_response, Function<void()> on_finished)
    : m_on_response(move(on_response))
    , m_on_finished(move(on_finished))
{
}

ServiceWorkerNavigationPreload::~ServiceWorkerNavigationPreload()
{
    stop();
}

// https://w3c.github.io/ServiceWorker/#on-fetch-request-algorithm
void ServiceWorkerNavigationPreload::process_response(NonnullRefPtr<Web::Fetch::Infrastructure::Response const> response, Web::Fetch::Engine::LocalBodyPresentation body)
{
    if (m_finished || !m_on_response)
        return;
    NonnullRefPtr protect = *this;
    auto on_response = move(m_on_response);

    // To processResponse for navigationPreloadResponse, run these substeps:
    // 1. If navigationPreloadResponse's type is "error", reject preloadResponse with a TypeError and terminate these
    //    substeps.
    // 2. Associate preloadResponseObject with navigationPreloadResponse.
    // 3. Resolve preloadResponse with preloadResponseObject.
    // NB: The service worker's process runs the substeps.
    if (response->is_network_error()) {
        on_response({}, {});
        finish();
        return;
    }
    m_response = response;
    auto descriptor = Web::ServiceWorker::describe_response(*response);

    // AD-HOC: The response's URL list is a clone of that of preloadRequest, which has every URL that the navigation
    //         was redirected through. A service worker that responded with such a response would have it refused as a
    //         redirected response to a request whose redirect mode is "manual".
    if (descriptor.url_list.size() > 1)
        descriptor.url_list.remove(0, descriptor.url_list.size() - 1);

    auto const* delivered_body = body.get_pointer<Web::Fetch::Engine::Delivered<Web::Fetch::Engine::NonNullLocalBodyHandle>>();
    if (!delivered_body) {
        on_response(move(descriptor), {});
        finish();
        return;
    }

    auto channel = IPC::TransportHandle::create_pair();
    auto transport = channel.is_error() ? ErrorOr<NonnullOwnPtr<IPC::Transport>> { channel.release_error() } : channel.value().first.create_transport();
    if (transport.is_error()) {
        dbgln("Unable to create the channel of a navigation preload response's body: {}", transport.error());
        on_response({}, {});
        finish();
        return;
    }
    m_connection = adopt_ref(*new Connection(transport.release_value(), *this));
    delivered_body->handle().visit(
        [&](Core::ImmutableBytes const& bytes) { m_whole_body = bytes; },
        [&](NonnullRefPtr<Web::Fetch::Engine::FetchByteChannel> const& body_channel) {
            m_body_channel = body_channel;
            m_channel_waiter = adopt_ref(*new ChannelWaiter(*this));
            body_channel->attach_consumer(*m_channel_waiter);
        });
    on_response(move(descriptor), move(channel.value().second));
    deliver();
}

void ServiceWorkerNavigationPreload::allow_delivery_up_to(u64 total_byte_count)
{
    m_allowed_byte_count = max(m_allowed_byte_count, total_byte_count);
    deliver();
}

void ServiceWorkerNavigationPreload::reader_went_away()
{
    if (m_finished)
        return;
    NonnullRefPtr protect = *this;
    auto on_finished = move(m_on_finished);
    stop();
    if (on_finished)
        on_finished();
}

void ServiceWorkerNavigationPreload::deliver()
{
    // Arming a waiter of the channel can wake it before the call returns, which delivers again.
    if (m_delivering) {
        m_deliver_again = true;
        return;
    }
    NonnullRefPtr protect = *this;
    TemporaryChange delivering { m_delivering, true };
    do {
        m_deliver_again = false;
        deliver_what_the_reader_allows();
    } while (m_deliver_again);
}

void ServiceWorkerNavigationPreload::deliver_what_the_reader_allows()
{
    if (m_finished || m_reader_was_told_the_end || !m_connection || !m_connection->is_open())
        return;
    auto allowance = m_allowed_byte_count - min(m_allowed_byte_count, m_delivered_byte_count);

    if (m_whole_body.has_value()) {
        auto remaining = m_whole_body->bytes().slice(static_cast<size_t>(m_delivered_byte_count));
        auto byte_count = static_cast<size_t>(min<u64>(remaining.size(), allowance));
        if (byte_count > 0) {
            m_connection->async_did_read_bytes(remaining.trim(byte_count));
            m_delivered_byte_count += byte_count;
        }
        if (m_delivered_byte_count == m_whole_body->size())
            end_body(true);
        return;
    }

    using Channel = Web::Fetch::Engine::FetchByteChannel;

    if (auto ticket = exchange(m_armed_waiter, {}); ticket.has_value())
        m_body_channel->disarm_waiter(*ticket);
    auto taken = m_body_channel->take_up_to(allowance);
    for (auto const& chunk : taken.taken) {
        m_connection->async_did_read_bytes(chunk.bytes());
        m_delivered_byte_count += chunk.size();
        allowance -= min<u64>(allowance, chunk.size());
    }
    taken.state.visit(
        [&](Channel::Open) {
            // A reader that allows no more bytes still has to hear of the body's end.
            if (allowance > 0)
                m_armed_waiter = m_body_channel->arm_waiter(Channel::BufferedAtLeast { 1 });
            else
                m_armed_waiter = m_body_channel->arm_waiter(Channel::EndOnly {});
        },
        [&](Channel::Closed) {
            if (taken.buffered_byte_count == 0)
                end_body(true);
        },
        [&](Channel::Errored const&) { end_body(false); },
        [&](Channel::ConsumerCancelled) { end_body(false); },
        [&](Channel::Transferred) { end_body(false); });
}

void ServiceWorkerNavigationPreload::end_body(bool succeeded)
{
    if (m_finished || m_reader_was_told_the_end)
        return;

    if (succeeded && m_fetch && m_response)
        m_fetch->did_read_response_body(*m_response);

    if (!m_connection || !m_connection->is_open()) {
        finish();
        return;
    }
    m_connection->async_did_end(succeeded);

    // The reader closes the channel once it is told how the body ended, which ends the preload. A preload that closed
    // the channel here would close it under the messages that the reader has yet to handle.
    m_reader_was_told_the_end = true;
    m_body_channel = nullptr;
    m_whole_body = {};
}

void ServiceWorkerNavigationPreload::finish()
{
    if (m_finished)
        return;
    m_finished = true;
    NonnullRefPtr protect = *this;
    m_on_response = nullptr;
    m_body_channel = nullptr;
    m_whole_body = {};
    if (auto on_finished = move(m_on_finished))
        on_finished();
}

// https://w3c.github.io/ServiceWorker/#on-fetch-request-algorithm
void ServiceWorkerNavigationPreload::cancel()
{
    if (m_finished)
        return;
    NonnullRefPtr protect = *this;

    // 15.1.8. If aborted, then:
    //         2. Abort preloadFetchController with deserializedError.
    // NB: The fetch that is aborted gives processResponse a network error, which rejects preloadResponse.
    if (auto on_response = move(m_on_response))
        on_response({}, {});
    stop();
}

void ServiceWorkerNavigationPreload::stop()
{
    auto has_ended = exchange(m_finished, true) || m_reader_was_told_the_end;
    m_on_response = nullptr;
    m_on_finished = nullptr;
    if (auto body_channel = move(m_body_channel); body_channel && !has_ended)
        (void)body_channel->cancel();
    m_whole_body = {};
    if (m_fetch && !has_ended)
        m_fetch->cancel();
    if (auto connection = move(m_connection)) {
        connection->forget_preload();
        connection->shutdown();
    }
}

}
