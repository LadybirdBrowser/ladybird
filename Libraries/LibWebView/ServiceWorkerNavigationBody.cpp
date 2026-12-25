/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NumericLimits.h>
#include <LibCore/EventLoop.h>
#include <LibFetch/ServiceWorker/ServiceWorkerResponseBodySinkEndpoint.h>
#include <LibFetch/ServiceWorker/ServiceWorkerResponseBodySourceEndpoint.h>
#include <LibIPC/ConnectionToServer.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/ServiceWorkerNavigationBody.h>

namespace WebView {

class ServiceWorkerNavigationBody::Connection final
    : public IPC::ConnectionToServer<ServiceWorkerResponseBodySinkEndpoint, ServiceWorkerResponseBodySourceEndpoint>
    , public ServiceWorkerResponseBodySinkEndpoint {
    C_OBJECT_ABSTRACT(Connection);

public:
    Connection(NonnullOwnPtr<IPC::Transport> transport, ServiceWorkerNavigationBody& body)
        : IPC::ConnectionToServer<ServiceWorkerResponseBodySinkEndpoint, ServiceWorkerResponseBodySourceEndpoint>(*this, move(transport))
        , m_body(body)
    {
    }

    void forget_body() { m_body = nullptr; }

private:
    virtual void die() override
    {
        if (auto body = m_body.strong_ref())
            body->did_end(false);
    }

    virtual void did_read_bytes(ByteBuffer bytes) override
    {
        if (auto body = m_body.strong_ref())
            body->did_read_bytes(move(bytes));
    }

    virtual void did_end(bool succeeded) override
    {
        if (auto body = m_body.strong_ref())
            body->did_end(succeeded);
    }

    WeakPtr<ServiceWorkerNavigationBody> m_body;
};

ErrorOr<NonnullRefPtr<ServiceWorkerNavigationBody>> ServiceWorkerNavigationBody::create(IPC::ChannelEnd<ServiceWorkerResponseBodySinkEndpoint> const& end)
{
    auto body = adopt_ref(*new ServiceWorkerNavigationBody);
    body->m_connection = TRY(end.connect<Connection>(*body));
    return body;
}

ServiceWorkerNavigationBody::~ServiceWorkerNavigationBody()
{
    close();
}

void ServiceWorkerNavigationBody::close()
{
    auto connection = move(m_connection);
    if (!connection)
        return;
    connection->forget_body();
    connection->shutdown();

    // A connection can be closed from one of its own handlers, so it is let go once that has returned.
    Core::deferred_invoke([connection = move(connection)] { });
}

void ServiceWorkerNavigationBody::read_prefix(size_t byte_count, Function<void(Optional<ReadonlyBytes>)> steps)
{
    VERIFY(!m_prefix_steps && !m_on_end);
    m_prefix_byte_count = byte_count;
    m_prefix_steps = move(steps);
    if (!m_ended.has_value() && m_bytes.size() < byte_count && m_connection && m_connection->is_open() && m_allowed_byte_count < byte_count) {
        m_allowed_byte_count = byte_count;
        m_connection->async_allow_delivery_up_to(byte_count);
    }

    // The steps never run before this returns.
    Core::deferred_invoke([weak_this = make_weak_ptr()] {
        if (auto self = weak_this.strong_ref())
            self->run_waiting_steps();
    });
}

void ServiceWorkerNavigationBody::read_to_end(Function<void(ReadonlyBytes)> on_bytes, Function<void(bool succeeded)> on_end)
{
    VERIFY(!m_prefix_steps && !m_on_end);
    m_on_bytes = move(on_bytes);
    m_on_end = move(on_end);
    if (!m_ended.has_value() && m_connection && m_connection->is_open()) {
        m_allowed_byte_count = NumericLimits<u64>::max();
        m_connection->async_allow_delivery_up_to(m_allowed_byte_count);
    }

    Core::deferred_invoke([weak_this = make_weak_ptr()] {
        if (auto self = weak_this.strong_ref())
            self->run_waiting_steps();
    });
}

Optional<Web::HTML::NavigationDocumentResponseBody> ServiceWorkerNavigationBody::take_for_document()
{
    VERIFY(!m_prefix_steps && !m_on_end);

    if (m_ended.has_value())
        return *m_ended ? Optional<Web::HTML::NavigationDocumentResponseBody> { move(m_bytes) } : Optional<Web::HTML::NavigationDocumentResponseBody> {};

    auto connection = move(m_connection);
    if (!connection)
        return {};

    // The messages that had arrived whole stay with this end of the channel, so they are read here first.
    Optional<IPC::ChannelEnd<ServiceWorkerResponseBodySinkEndpoint>> channel;
    if (connection->is_open()) {
        if (auto released = connection->transport().release_for_transfer(); !released.is_error())
            channel = IPC::ChannelEnd<ServiceWorkerResponseBodySinkEndpoint> { released.release_value() };
        connection->dispatch_pending_messages();
    }
    connection->forget_body();
    connection->shutdown();

    Core::deferred_invoke([connection = move(connection)] { });

    if (m_ended.has_value())
        return *m_ended ? Optional<Web::HTML::NavigationDocumentResponseBody> { move(m_bytes) } : Optional<Web::HTML::NavigationDocumentResponseBody> {};
    if (!channel.has_value())
        return {};
    return Web::HTML::NavigationResponseBodyStream { .bytes_read = move(m_bytes), .channel = channel.release_value() };
}

void ServiceWorkerNavigationBody::did_read_bytes(ByteBuffer bytes)
{
    if (m_ended.has_value())
        return;
    if (m_on_bytes) {
        m_on_bytes(bytes);
        return;
    }
    m_bytes.append(bytes);
    run_waiting_steps();
}

void ServiceWorkerNavigationBody::did_end(bool succeeded)
{
    if (m_ended.has_value())
        return;
    m_ended = succeeded;

    close();
    run_waiting_steps();
}

void ServiceWorkerNavigationBody::run_waiting_steps()
{
    NonnullRefPtr protect = *this;
    if (m_prefix_steps && (m_ended.has_value() || m_bytes.size() >= m_prefix_byte_count)) {
        auto steps = move(m_prefix_steps);
        if (m_ended == false)
            steps({});
        else
            steps(m_bytes.bytes());
        return;
    }

    if (!m_on_end)
        return;
    if (m_on_bytes && !m_bytes.is_empty()) {
        auto bytes = move(m_bytes);
        m_on_bytes(bytes);
    }
    if (m_ended.has_value()) {
        m_on_bytes = nullptr;
        auto on_end = move(m_on_end);
        on_end(*m_ended);
    }
}

// https://w3c.github.io/ServiceWorker/#create-fetch-event-and-dispatch
RefPtr<Web::Fetch::Infrastructure::Response> response_from_fetch_event_result(Web::ServiceWorker::FetchEventResult& result, URL::Origin const& served_origin, BlobURLStore const* blob_url_store, RefPtr<ServiceWorkerNavigationBody>& response_body)
{
    using Response = Web::Fetch::Infrastructure::Response;

    return result.visit(
        // 21.4. Return null.
        [](Web::ServiceWorker::FetchEventFallback) -> RefPtr<Response> { return nullptr; },
        // 21.1.2. Return networkError.
        // 22.2. Return networkError.
        [](Web::ServiceWorker::FetchEventNetworkError) -> RefPtr<Response> {
            return Response::network_error("The service worker did not respond to the fetch event with a response"_string);
        },
        // 24. Return response.
        [&](Web::ServiceWorker::FetchEventResponseWithBody& response_with_body) -> RefPtr<Response> {
            auto& descriptor = response_with_body.response;

            // AD-HOC: The response's URL decides the origin of a navigation's document, and becomes the URL of a
            //         worker, so a URL list from the service worker's process is used only if every URL in it is of the
            //         origin of the request's current URL. Main fetch sets an empty URL list to a clone of the
            //         request's URL list.
            for (auto& url : descriptor.url_list)
                (void)rebind_blob_url_entry_named_by_process(blob_url_store, url, [](auto const&) { return false; });
            if (any_of(descriptor.url_list, [&](URL::URL const& url) { return !url.origin().is_same_origin(served_origin); }))
                descriptor.url_list.clear();

            if (descriptor.type == Response::Type::Error)
                return Response::network_error("The service worker responded with a network error"_string);

            // https://w3c.github.io/ServiceWorker/#fetch-event-respondwith
            // 10.2.5.7. Set potentialResponse's body to a new body whose stream is newStream.
            // NB: The caller has newStream. The response has no body here.
            if (response_with_body.body.has_value()) {
                auto body = ServiceWorkerNavigationBody::create(*response_with_body.body);
                if (body.is_error()) {
                    dbgln("Unable to take up the channel of a service worker's response body: {}", body.error());
                    return Response::network_error("The body of the service worker's response could not be read"_string);
                }
                response_body = body.release_value();
            }
            return Web::ServiceWorker::response_of_type(descriptor.type, Web::ServiceWorker::internal_response_from(descriptor));
        });
}

}
