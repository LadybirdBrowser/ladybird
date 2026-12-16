/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/Span.h>
#include <LibWeb/Export.h>
#include <LibWeb/MediaClient/RustFFI.h>

namespace MediaClient {

// The renderer's end of a media stream that the media server demuxes, which the client in Rust holds.
class WEB_API RemoteMediaStream : public RefCounted<RemoteMediaStream> {
public:
    static NonnullRefPtr<RemoteMediaStream> create();
    ~RemoteMediaStream();

    RustFFI::RemoteMediaStream const& rust_media_stream() const { return *m_stream; }

    using DataRequestCallback = Function<void(Optional<u64> offset)>;
    void set_data_request_callback(DataRequestCallback);
    void set_may_idle(bool);

    ErrorOr<void> add_chunk_at(u64 offset, ReadonlyBytes);
    void set_expected_size(u64);
    void close();

private:
    explicit RemoteMediaStream(RustFFI::RemoteMediaStream const*);

    RustFFI::RemoteMediaStream const* m_stream { nullptr };
};

}
