/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/Format.h>
#include <AK/NeverDestroyed.h>
#include <AK/Vector.h>
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/TransportHandleFFI.h>
#include <LibWeb/Loader/ResourceLoader.h>
#include <LibWeb/WebRTC/HelperConnection.h>
#include <LibWeb/WebRTC/IncomingAudioThread.h>

namespace Web::WebRTC {

struct RustHostLookupReply;

extern "C" {
// Defined in Bindings/Rust/src/web_rtc/agent.rs.
RustHelperConnection const* web_rust_rtc_acquire_existing_helper();

// Defined in Bindings/Rust/src/web_rtc/helper_connection.rs.
void web_rust_rtc_helper_release(RustHelperConnection const*);
void web_rust_rtc_helper_add_audio_track(RustHelperConnection const*, u64 pc_id, u64 sender_id);
void web_rust_rtc_helper_add_video_track(RustHelperConnection const*, u64 pc_id, u64 sender_id, ReadonlySpan<ReadonlyBytes> sendable_codecs);
void web_rust_rtc_helper_remove_track(RustHelperConnection const*, u64 pc_id, u64 sender_id);
void web_rust_rtc_helper_send_encoded_audio_frame(RustHelperConnection const*, u64 sender_id, u32 duration_micros, ReadonlyBytes payload);
void web_rust_rtc_helper_send_encoded_video_frame(RustHelperConnection const*, u64 sender_id, u32 duration_micros, ReadonlyBytes payload);
void web_rust_rtc_helper_request_key_frame(RustHelperConnection const*, u64 pc_id, u64 receiver_id);
void web_rust_rtc_answer_host_lookup(RustHostLookupReply*, ReadonlySpan<ReadonlyBytes> addresses);
void web_rust_rtc_abandon_host_lookup(RustHostLookupReply*);

// Called by Bindings/Rust/src/web_rtc/helper_connection.rs.
bool web_rtc_launch_helper(LadybirdIPCTransportHandle client);
void web_rtc_start_incoming_audio_thread(void* receiver, void (*receive)(void* receiver, LadybirdIPCTransportHandle));
void web_rtc_resolve_host_for_helper(RustHostLookupReply*, ReadonlyBytes host);
}

static NeverDestroyed<HelperConnection::Launcher> s_launcher;

void HelperConnection::set_launcher(Launcher launcher)
{
    *s_launcher = move(launcher);
}

Optional<HelperConnection> HelperConnection::existing()
{
    auto const* connection = web_rust_rtc_acquire_existing_helper();
    if (!connection)
        return {};
    return HelperConnection { connection };
}

HelperConnection::~HelperConnection()
{
    if (m_connection)
        web_rust_rtc_helper_release(m_connection);
}

void HelperConnection::add_audio_track(u64 pc_id, u64 sender_id) const
{
    web_rust_rtc_helper_add_audio_track(m_connection, pc_id, sender_id);
}

void HelperConnection::add_video_track(u64 pc_id, u64 sender_id, ReadonlySpan<StringView> sendable_codecs) const
{
    Vector<ReadonlyBytes> codecs;
    codecs.ensure_capacity(sendable_codecs.size());
    for (auto codec : sendable_codecs)
        codecs.unchecked_append(codec.bytes());
    web_rust_rtc_helper_add_video_track(m_connection, pc_id, sender_id, codecs);
}

void HelperConnection::remove_track(u64 pc_id, u64 sender_id) const
{
    web_rust_rtc_helper_remove_track(m_connection, pc_id, sender_id);
}

void HelperConnection::send_encoded_audio_frame(u64 sender_id, u32 duration_micros, ReadonlyBytes payload) const
{
    web_rust_rtc_helper_send_encoded_audio_frame(m_connection, sender_id, duration_micros, payload);
}

void HelperConnection::send_encoded_video_frame(u64 sender_id, u32 duration_micros, ReadonlyBytes payload) const
{
    web_rust_rtc_helper_send_encoded_video_frame(m_connection, sender_id, duration_micros, payload);
}

void HelperConnection::request_key_frame(u64 pc_id, u64 receiver_id) const
{
    web_rust_rtc_helper_request_key_frame(m_connection, pc_id, receiver_id);
}

bool web_rtc_launch_helper(LadybirdIPCTransportHandle ffi_client)
{
    IPC::ChannelEnd<WebRTCClientServerEndpoint> client { IPC::transport_handle_from_ffi(ffi_client) };
    if (!*s_launcher) {
        dbgln("WebRTC: No way to reach a WebRTC helper in this process");
        return false;
    }
    (*s_launcher)(move(client));
    return true;
}

void web_rtc_start_incoming_audio_thread(void* receiver, void (*receive)(void* receiver, LadybirdIPCTransportHandle))
{
    auto received_audio_writer = start_incoming_audio_thread();
    if (received_audio_writer.is_error()) {
        dbgln("WebRTC: Unable to receive audio from a WebRTC helper: {}", received_audio_writer.error());
        return;
    }
    auto result = received_audio_writer.value().handle().hand_over_to_rust([&](LadybirdIPCTransportHandle ffi_handle) {
        receive(receiver, ffi_handle);
    });
    if (result.is_error())
        dbgln("WebRTC: Unable to hand the writer of received audio over: {}", result.error());
}

// The helper learns that no answer comes if this is destroyed without one.
class HostLookupReply {
    AK_MAKE_NONCOPYABLE(HostLookupReply);

public:
    explicit HostLookupReply(RustHostLookupReply* reply)
        : m_reply(reply)
    {
    }

    HostLookupReply(HostLookupReply&& other)
        : m_reply(exchange(other.m_reply, nullptr))
    {
    }

    ~HostLookupReply()
    {
        if (m_reply)
            web_rust_rtc_abandon_host_lookup(m_reply);
    }

    void send(ReadonlySpan<ByteString> addresses)
    {
        Vector<ReadonlyBytes> address_bytes;
        address_bytes.ensure_capacity(addresses.size());
        for (auto const& address : addresses)
            address_bytes.unchecked_append(address.bytes());
        web_rust_rtc_answer_host_lookup(exchange(m_reply, nullptr), address_bytes);
    }

private:
    RustHostLookupReply* m_reply { nullptr };
};

void web_rtc_resolve_host_for_helper(RustHostLookupReply* rust_reply, ReadonlyBytes host)
{
    HostLookupReply reply { rust_reply };

    // NB: A lookup carries no site's state, so it goes to the RequestServer with no site.
    auto request_client = ResourceLoader::the().request_client_for_top_level_site({});
    if (!request_client) {
        reply.send({});
        return;
    }
    request_client->resolve_host(ByteString { StringView { host } }, Requests::RequestClient::HostCacheUse::Normal, [reply = move(reply)](Vector<ByteString> addresses, ByteString) mutable {
        reply.send(addresses);
    });
}

}
