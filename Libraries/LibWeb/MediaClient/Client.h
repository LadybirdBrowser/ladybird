/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/FixedArray.h>
#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <LibIPC/ChannelEnd.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibWeb/Export.h>
#include <LibWeb/MediaClient/RustFFI.h>

class MediaServerEndpoint;

namespace MediaClient {

struct DemuxedVideoFrame {
    Media::CodecID codec_id { Media::CodecID::Unknown };
    bool is_keyframe { false };
    AK::Duration duration;
    FixedArray<u8> data;
};

// A reference to the connection of this thread to its MediaServer, which the client in Rust holds.
class WEB_API Client final : public RefCounted<Client> {
public:
    using ServerConnector = Function<void(IPC::ChannelEnd<MediaServerEndpoint>)>;

    // Installed by the process that reaches the Browser, which spawns a MediaServer for each client that it is handed. If
    // it cannot, the client is dropped, and the connection dies.
    static void set_server_connector(ServerConnector);

    // The process's connection to its MediaServer, established on first use and dropped once it has had no
    // sessions for a while. Each connection is a fresh server process, so a holder of state tied to one keeps
    // its generation to notice a replacement.
    static ErrorOr<NonnullRefPtr<Client>, ByteString> acquire();

    ~Client();

    u64 generation() const;
    // False for a client that was lost because no server could be launched for it.
    bool did_server_start() const;
    void shutdown();

    // The synchronous query serves an API that must answer on the spot.
    RustFFI::MediaSupport query_file_media_support(StringView type, StringView subtype, Optional<StringView> codecs_parameter);

    // The coded frames that start the first video track of a whole media file, as the server demuxes them, or none
    // if the media has no video track that can be read.
    Optional<Vector<DemuxedVideoFrame>> demux_video_frames(ReadonlyBytes media);

private:
    friend class RemoteLiveAudioSource;
    friend class RemoteLivePictureSource;
    explicit Client(RustFFI::Client const*);

    RustFFI::Client const* m_client { nullptr };
};

}
