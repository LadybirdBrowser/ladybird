/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <LibGfx/Size.h>
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/Forward.h>
#include <LibWeb/MediaClient/Forward.h>

class PictureFeedServerEndpoint;

namespace MediaClient {

class RemoteLivePictureSource {
    AK_MAKE_NONCOPYABLE(RemoteLivePictureSource);
    AK_MAKE_NONMOVABLE(RemoteLivePictureSource);
    AK_ALLOC_WITH_KMALLOC;

public:
    static NonnullOwnPtr<RemoteLivePictureSource> create(Client const&, Function<void()> on_connection_lost);
    ~RemoteLivePictureSource();

    u64 generation() const { return m_generation; }
    bool has_lost_connection() const;

    RustFFI::RemoteLivePictureSource const& rust_source() const { return *m_source; }
    // Makes a channel, gives one end to the picture source, and returns the other for what makes the pictures.
    ErrorOr<IPC::ChannelEnd<PictureFeedServerEndpoint>> create_feed();
    void add_black_picture(Gfx::IntSize);

private:
    RemoteLivePictureSource(RustFFI::RemoteLivePictureSource const*, u64 generation);

    RustFFI::RemoteLivePictureSource const* m_source;
    u64 m_generation;
};

}
