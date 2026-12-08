/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/NeverDestroyed.h>
#include <LibIPC/Connection.h>
#include <LibIPC/TransportHandleFFI.h>
#include <LibWeb/MediaClient/Client.h>
#include <LibWeb/MediaClient/RemotePlaybackManager.h>

namespace MediaClient {

// A connection serves the thread that made it, so each agent has one of its own.
static thread_local NeverDestroyed<Client::TransportFactory> s_transport_factory;

void Client::set_transport_factory(TransportFactory factory)
{
    *s_transport_factory = move(factory);
    if (!*s_transport_factory)
        RustFFI::media_client_forget_client_of_this_thread();
}

static ErrorOr<void> hand_media_server_transport_to_rust(Function<void(LadybirdIPCTransportHandle)> const& hand_over)
{
    if (!*s_transport_factory)
        return Error::from_string_literal("No media server transport factory is installed");
    auto handle = TRY((*s_transport_factory)());
    return handle.hand_over_to_rust(hand_over);
}

void RustFFI::media_client_request_media_server_transport(void* receiver, void (*receive)(void* receiver, LadybirdIPCTransportHandle handle), void (*fail)(void* receiver, ReadonlyBytes error))
{
    auto result = hand_media_server_transport_to_rust([&](LadybirdIPCTransportHandle handle) {
        receive(receiver, handle);
    });
    if (result.is_error()) {
        auto description = ByteString::formatted("{}", result.error());
        fail(receiver, description.bytes());
    }
}

RustFFI::CancellableWaitStart RustFFI::media_client_begin_cancellable_wait(void* context, void (*cancel)(void* context))
{
    switch (IPC::SyncRequestCanceller::begin_wait_on_this_thread(context, cancel)) {
    case IPC::SyncRequestCanceller::WaitStart::NoCancellerInstalled:
        return RustFFI::CancellableWaitStart::NoCancellerInstalled;
    case IPC::SyncRequestCanceller::WaitStart::MayWait:
        return RustFFI::CancellableWaitStart::MayWait;
    case IPC::SyncRequestCanceller::WaitStart::AlreadyCancelled:
        return RustFFI::CancellableWaitStart::AlreadyCancelled;
    }
    VERIFY_NOT_REACHED();
}

void RustFFI::media_client_end_cancellable_wait()
{
    IPC::SyncRequestCanceller::end_wait_on_this_thread();
}

ErrorOr<NonnullRefPtr<Client>, ByteString> Client::acquire()
{
    ByteString error;
    auto const* client = RustFFI::media_client_acquire(&error, [](void* error_sink, ReadonlyBytes description) {
        *static_cast<ByteString*>(error_sink) = ByteString(description);
    });
    if (!client)
        return error;
    return adopt_ref(*new Client(client));
}

Client::Client(RustFFI::Client const* client)
    : m_client(client)
{
}

Client::~Client()
{
    RustFFI::media_client_release(m_client);
}

u64 Client::generation() const
{
    return RustFFI::media_client_generation(m_client);
}

void Client::shutdown()
{
    RustFFI::media_client_shutdown(m_client);
}

RustFFI::MediaSupport Client::query_file_media_support(StringView type, StringView subtype, Optional<StringView> codecs_parameter)
{
    return RustFFI::media_client_query_file_media_support(m_client, type.bytes(), subtype.bytes(), codecs_parameter.has_value(), codecs_parameter.value_or({}).bytes());
}

Optional<Vector<Media::CodedFrame>> Client::demux_video_frames(ReadonlyBytes media)
{
    Vector<Media::CodedFrame> frames;
    auto demuxed = RustFFI::media_client_demux_video_frames(m_client, media, &frames, [](void* frames, u8 codec_id, bool is_keyframe, AK::SharedMemoryCodec<AK::Duration>::Representation duration, ReadonlyBytes data) {
        auto flags = is_keyframe ? Media::FrameFlags::Keyframe : Media::FrameFlags::None;
        static_cast<Vector<Media::CodedFrame>*>(frames)->append(Media::CodedFrame { static_cast<Media::CodecID>(codec_id), AK::Duration::zero(), AK::Duration::zero(), duration_from_ffi(duration), flags, MUST(FixedArray<u8>::create(data)) });
    });
    if (!demuxed)
        return {};
    return frames;
}

}
