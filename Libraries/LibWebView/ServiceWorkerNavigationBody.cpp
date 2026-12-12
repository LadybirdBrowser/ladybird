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

ErrorOr<NonnullRefPtr<ServiceWorkerNavigationBody>> ServiceWorkerNavigationBody::create(IPC::TransportHandle const& handle)
{
    auto transport = TRY(handle.create_transport());
    auto body = adopt_ref(*new ServiceWorkerNavigationBody);
    body->m_connection = adopt_ref(*new Connection(move(transport), body));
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
    Optional<IPC::TransportHandle> channel;
    if (connection->is_open()) {
        if (auto released = connection->transport().release_for_transfer(); !released.is_error())
            channel = released.release_value();
        connection->dispatch_pending_messages();
    }
    connection->forget_body();
    connection->shutdown();

    Core::deferred_invoke([connection = move(connection)] { });

    if (m_ended.has_value())
        return *m_ended ? Optional<Web::HTML::NavigationDocumentResponseBody> { move(m_bytes) } : Optional<Web::HTML::NavigationDocumentResponseBody> {};
    if (!channel.has_value())
        return {};
    return Web::HTML::NavigationResponseBodyStream { .bytes_read = move(m_bytes), .channel = channel.release_value(), .allowed_byte_count = m_allowed_byte_count };
}

void ServiceWorkerNavigationBody::did_read_bytes(ByteBuffer bytes)
{
    if (m_ended.has_value())
        return;
    if (m_byte_count_from_source + bytes.size() > m_allowed_byte_count) {
        misbehaved("The service worker's process delivered more of the body than it was allowed"sv);
        return;
    }
    m_byte_count_from_source += bytes.size();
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

void ServiceWorkerNavigationBody::cancel()
{
    did_end(false);
}

void ServiceWorkerNavigationBody::misbehaved(StringView reason)
{
    dbgln("A service worker's process misbehaved delivering a navigation's response body: {}", reason);
    did_end(false);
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

        // The steps for the bytes can cancel the body, which runs the end steps before they return.
        if (!m_on_end)
            return;
    }
    if (m_ended.has_value()) {
        m_on_bytes = nullptr;
        auto on_end = move(m_on_end);
        on_end(*m_ended);
    }
}

}
