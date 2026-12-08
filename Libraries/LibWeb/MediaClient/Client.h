/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/Vector.h>
#include <LibIPC/Forward.h>
#include <LibMediaCodecs/CodedFrame.h>
#include <LibWeb/Export.h>
#include <LibWeb/MediaClient/RustFFI.h>

namespace MediaClient {

// A reference to the connection of this thread to its MediaServer, which the client in Rust holds.
class WEB_API Client final : public RefCounted<Client> {
public:
    using TransportFactory = Function<ErrorOr<NonnullOwnPtr<IPC::Transport>>()>;

    // Installed by the process that reaches the Browser, which spawns the process's MediaServer and brokers the
    // connection to it on request.
    static void set_transport_factory(TransportFactory);

    // The process's connection to its MediaServer, established on first use and dropped once it has had no
    // sessions for a while. Each connection is a fresh server process, so a holder of state tied to one keeps
    // its generation to notice a replacement.
    static ErrorOr<NonnullRefPtr<Client>, ByteString> acquire();

    ~Client();

    u64 generation() const;
    void shutdown();

    // The synchronous query serves an API that must answer on the spot.
    RustFFI::MediaSupport query_file_media_support(StringView type, StringView subtype, Optional<StringView> codecs_parameter);

    // The coded frames that start the first video track of a whole media file, as the server demuxes them, or none
    // if the media has no video track that can be read. Their timestamps are left at zero.
    Optional<Vector<Media::CodedFrame>> demux_video_frames(ReadonlyBytes media);

private:
    explicit Client(RustFFI::Client const*);

    RustFFI::Client const* m_client { nullptr };
};

}
