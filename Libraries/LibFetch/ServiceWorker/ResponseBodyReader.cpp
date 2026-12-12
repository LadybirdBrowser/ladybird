/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashTable.h>
#include <AK/NeverDestroyed.h>
#include <LibCore/EventLoop.h>
#include <LibFetch/Fetch/Infrastructure/FetchParams.h>
#include <LibFetch/ServiceWorker/ResponseBodyReader.h>
#include <LibFetch/ServiceWorker/ServiceWorkerResponseBodySinkEndpoint.h>
#include <LibFetch/ServiceWorker/ServiceWorkerResponseBodySourceEndpoint.h>
#include <LibIPC/ConnectionToServer.h>
#include <LibRequests/Request.h>

namespace Web::ServiceWorker {

class ResponseBodyReader::Connection final
    : public IPC::ConnectionToServer<ServiceWorkerResponseBodySinkEndpoint, ServiceWorkerResponseBodySourceEndpoint>
    , public ServiceWorkerResponseBodySinkEndpoint {
    C_OBJECT_ABSTRACT(Connection);

public:
    Connection(NonnullOwnPtr<IPC::Transport> transport, ResponseBodyReader& reader)
        : IPC::ConnectionToServer<ServiceWorkerResponseBodySinkEndpoint, ServiceWorkerResponseBodySourceEndpoint>(*this, move(transport))
        , m_reader(reader)
    {
    }

    void forget_reader() { m_reader = nullptr; }

private:
    virtual void die() override
    {
        if (auto reader = m_reader.strong_ref())
            reader->did_end(false);
    }

    virtual void did_read_bytes(ByteBuffer bytes) override
    {
        if (auto reader = m_reader.strong_ref())
            reader->did_read_bytes(move(bytes));
    }

    virtual void did_end(bool succeeded) override
    {
        if (auto reader = m_reader.strong_ref())
            reader->did_end(succeeded);
    }

    WeakPtr<ResponseBodyReader> m_reader;
};

ErrorOr<NonnullRefPtr<ResponseBodyReader>> ResponseBodyReader::create(IPC::TransportHandle const& handle, RefPtr<Fetch::Infrastructure::FetchParams const> fetch_params, ByteBuffer bytes_read_before, u64 byte_count_allowed_before)
{
    auto transport = TRY(handle.create_transport());
    auto pump = Fetch::Fetching::NetworkBodyPump::create(move(fetch_params), Fetch::Engine::FetchBodyDeliveryGate::NavigationHold::None);
    auto reader = adopt_ref(*new ResponseBodyReader(pump, move(bytes_read_before), byte_count_allowed_before));
    reader->m_connection = adopt_ref(*new Connection(move(transport), reader));
    pump->delivery_gate()->attach_transport(reader);
    return reader;
}

static HashTable<ResponseBodyReader*>& readers_of_this_thread()
{
    static thread_local NeverDestroyed<HashTable<ResponseBodyReader*>> readers;
    return *readers;
}

ResponseBodyReader::ResponseBodyReader(NonnullRefPtr<Fetch::Fetching::NetworkBodyPump> pump, ByteBuffer bytes_read_before, u64 byte_count_allowed_before)
    : m_pump(move(pump))
    , m_undelivered_bytes(move(bytes_read_before))
    , m_byte_count_from_source(m_undelivered_bytes.size())
    , m_byte_count_allowed_from_source(byte_count_allowed_before)
{
    readers_of_this_thread().set(this);
}

ResponseBodyReader::~ResponseBodyReader()
{
    readers_of_this_thread().remove(this);
    close();
}

void ResponseBodyReader::tear_down_all_on_this_thread()
{
    // Stopping a reader can drop the last reference to it, which removes it from the set.
    Vector<NonnullRefPtr<ResponseBodyReader>> readers;
    readers.ensure_capacity(readers_of_this_thread().size());
    for (auto* reader : readers_of_this_thread())
        readers.unchecked_append(*reader);
    for (auto& reader : readers)
        reader->stop();
}

void ResponseBodyReader::set_response(NonnullRefPtr<Fetch::Infrastructure::Response> response)
{
    m_pump->set_response(move(response));
}

void ResponseBodyReader::set_on_end(Function<void(Optional<StringView> error)> on_end)
{
    m_on_end = move(on_end);
}

void ResponseBodyReader::run_end_steps(Optional<StringView> error)
{
    if (auto on_end = move(m_on_end))
        on_end(error);
}

void ResponseBodyReader::close()
{
    auto connection = move(m_connection);
    if (!connection)
        return;
    connection->forget_reader();
    connection->shutdown();

    // A connection can be closed from one of its own handlers, so it is let go once that has returned.
    Core::deferred_invoke([connection = move(connection)] { });
}

void ResponseBodyReader::resume_body_delivery_up_to(u64 byte_count)
{
    m_allowance = byte_count;
    deliver();
    if (m_finished || !m_connection || !m_connection->is_open())
        return;

    // The source may deliver what the consumer allows beyond the bytes that are already here.
    if (m_allowance > m_undelivered_bytes.size()) {
        auto total_byte_count = m_byte_count_from_source + (m_allowance - m_undelivered_bytes.size());
        m_byte_count_allowed_from_source = max(m_byte_count_allowed_from_source, total_byte_count);
        m_connection->async_allow_delivery_up_to(total_byte_count);
    }
}

void ResponseBodyReader::pause_body_delivery()
{
    // The source delivers only what it was allowed to, and what still arrives waits here.
    m_allowance = 0;
}

void ResponseBodyReader::stop()
{
    if (m_finished)
        return;
    m_finished = true;
    m_undelivered_bytes.clear();
    run_end_steps("The service worker's response body was stopped"sv);
    auto pump = m_pump;
    pump->handle_network_teardown(Requests::Request::TeardownReason::Stopped);
    close();
}

void ResponseBodyReader::source_misbehaved(StringView reason)
{
    dbgln("The source of a response body misbehaved: {}", reason);
    if (m_finished)
        return;
    m_finished = true;
    m_undelivered_bytes.clear();
    auto error = "The source of the response body misbehaved"sv;
    run_end_steps(error);
    auto pump = m_pump;
    pump->handle_network_error(error);
    close();
}

void ResponseBodyReader::did_read_bytes(ByteBuffer bytes)
{
    if (m_finished || m_ended.has_value())
        return;
    if (m_byte_count_from_source + bytes.size() > m_byte_count_allowed_from_source) {
        source_misbehaved("It delivered more of the body than it was allowed"sv);
        return;
    }
    m_byte_count_from_source += bytes.size();
    m_undelivered_bytes.append(bytes.bytes());
    deliver();
}

void ResponseBodyReader::did_end(bool succeeded)
{
    if (m_finished || m_ended.has_value())
        return;
    m_ended = succeeded;
    close();
    deliver();
}

void ResponseBodyReader::deliver()
{
    if (m_finished)
        return;
    NonnullRefPtr protect = *this;

    if (auto byte_count = static_cast<size_t>(min<u64>(m_undelivered_bytes.size(), m_allowance)); byte_count > 0) {
        auto bytes = m_undelivered_bytes.take(byte_count);
        m_allowance -= byte_count;
        m_pump->handle_network_data(Requests::ResponseData::from_bytes(bytes));
        if (m_finished)
            return;
    }

    if (!m_ended.has_value() || (*m_ended && !m_undelivered_bytes.is_empty()))
        return;
    m_finished = true;
    auto pump = m_pump;
    if (*m_ended) {
        // The pump records the sizes of the body that the end steps report.
        pump->handle_network_complete();
        run_end_steps({});
    } else {
        auto error = "The service worker's response body errored"sv;
        run_end_steps(error);
        pump->handle_network_error(error);
    }
    close();
}

}
