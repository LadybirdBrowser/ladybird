/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <AK/RefPtr.h>
#include <LibFetch/Export.h>
#include <LibFetch/Fetch/Engine/FetchBodyDeliveryGate.h>
#include <LibFetch/Fetch/Engine/FetchByteChannel.h>
#include <LibFetch/Fetch/Fetching/NetworkBodyPump.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibFetch/ServiceWorker/UndeliveredBytes.h>
#include <LibIPC/TransportHandle.h>

namespace Web::ServiceWorker {

// Reads the body of a response that a service worker gave a fetch event, which the service worker's process delivers
// through a channel of its own. Every method runs on the loop the reader was created on.
class FETCH_API ResponseBodyReader final : public Fetch::Engine::FetchBodyDeliveryGate::Transport {
public:
    // The reader keeps itself alive until the body ends, fails or is cancelled. The fetch params are those of the fetch
    // that the response is for, if a fetch engine of this process runs it. A channel that was read before comes with
    // the bytes read from it and the total that its source was allowed to deliver through it.
    static ErrorOr<NonnullRefPtr<ResponseBodyReader>> create(IPC::TransportHandle const&, RefPtr<Fetch::Infrastructure::FetchParams const>, ByteBuffer bytes_read_before = {}, u64 byte_count_allowed_before = 0);

    virtual ~ResponseBodyReader() override;

    static void tear_down_all_on_this_thread();

    [[nodiscard]] NonnullRefPtr<Fetch::Engine::FetchByteChannel> const& channel() const { return m_pump->channel(); }

    // The response whose body sizes the reader records once the body completes.
    void set_response(NonnullRefPtr<Fetch::Infrastructure::Response>);

    // Steps for when the body completes, fails or is stopped, which get an error for a body that did not complete.
    void set_on_end(Function<void(Optional<StringView> error)>);

    // Whether the body has completed, failed or been stopped.
    [[nodiscard]] bool has_finished() const { return m_finished; }

    virtual void resume_body_delivery_up_to(u64 byte_count) override;
    virtual void pause_body_delivery() override;
    virtual void stop() override;

private:
    class Connection;

    ResponseBodyReader(NonnullRefPtr<Fetch::Fetching::NetworkBodyPump>, ByteBuffer bytes_read_before, u64 byte_count_allowed_before);

    void source_misbehaved(StringView reason);
    void did_read_bytes(ByteBuffer);
    void did_end(bool succeeded);
    void deliver();
    void run_end_steps(Optional<StringView> error);
    void close();

    NonnullRefPtr<Fetch::Fetching::NetworkBodyPump> m_pump;
    RefPtr<Connection> m_connection;
    Function<void(Optional<StringView> error)> m_on_end;

    UndeliveredBytes m_undelivered_bytes;
    u64 m_allowance { 0 };
    u64 m_byte_count_from_source { 0 };
    u64 m_byte_count_allowed_from_source { 0 };
    Optional<bool> m_ended;
    bool m_finished { false };
};

}
