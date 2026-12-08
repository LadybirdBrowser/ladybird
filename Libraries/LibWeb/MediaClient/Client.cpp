/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/MediaClient/Client.h>
#include <LibWeb/MediaClient/ClientConnection.h>
#include <LibWeb/MediaClient/RemotePlaybackManager.h>

namespace MediaClient {

void Client::set_transport_factory(TransportFactory factory)
{
    ClientConnection::set_transport_factory(move(factory));
}

ErrorOr<NonnullRefPtr<Client>, ByteString> Client::acquire()
{
    auto const* client = RustFFI::media_client_acquire(nullptr, [](void*, ReadonlyBytes) { });
    if (!client)
        return ByteString::formatted("{}", ClientConnection::last_creation_error());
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
