/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashTable.h>
#include <ImageDecoder/ImageDecoderClientEndpoint.h>
#include <ImageDecoder/ImageDecoderServerEndpoint.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Promise.h>
#include <LibGfx/ColorSpace.h>
#include <LibGfx/GainMap.h>
#include <LibIPC/ConnectionToServer.h>
#include <LibIPC/ReplyScope.h>

namespace ImageDecoderClient {

struct Frame {
    NonnullRefPtr<Gfx::Bitmap> bitmap;
    u32 duration { 0 };
};

struct DecodedImage {
    bool is_animated { false };
    Gfx::FloatPoint scale { 1, 1 };
    u32 loop_count { 0 };
    u32 frame_count { 0 };
    // Empty for a still image that reached the limit from which its frame is left out.
    Vector<Frame> frames;
    Vector<u32> all_durations;
    Gfx::ColorSpace color_space;
    i64 session_id { 0 };
    Optional<Gfx::GainMap> gain_map {};
    // The size of the image, which its frames have unless it can be decoded at reduced sizes.
    Gfx::IntSize natural_size;
    bool can_decode_at_reduced_sizes { false };
};

struct DecodedFirstFrame {
    NonnullRefPtr<Gfx::Bitmap> bitmap;
    Gfx::ColorSpace color_space;
    Optional<Gfx::GainMap> gain_map {};
};

// A copy of the bytes of an image file for the decoder, which is not valid if there are none or no memory for them. The
// decoder rejects such a buffer.
Core::AnonymousBuffer share_encoded_data(ReadonlyBytes);

class Client final
    : public IPC::ConnectionToServer<ImageDecoderClientEndpoint, ImageDecoderServerEndpoint>
    , public ImageDecoderClientEndpoint {
    C_OBJECT_ABSTRACT(Client);

public:
    Client(NonnullOwnPtr<IPC::Transport>);

    NonnullRefPtr<Core::Promise<DecodedImage>> decode_image(Core::AnonymousBuffer encoded_data, Function<ErrorOr<void>(DecodedImage&)> on_resolved, Function<void(Error&)> on_rejected, Optional<Gfx::IntSize> ideal_size = {}, Optional<ByteString> mime_type = {}, Optional<u64> still_frame_byte_limit = {});

    ErrorOr<DecodedFirstFrame> decode_first_frame_synchronously(Core::AnonymousBuffer encoded_data, Optional<ByteString> mime_type = {});

    void stop_animation_decode(i64 session_id);

    // Whether nothing depends on this connection: no decode waits on it, and no animation it opened is still playing.
    bool is_idle() const { return m_decodes.is_empty() && m_animation_sessions.is_empty(); }

    Function<void()> on_death;

private:
    void verify_event_loop() const;
    virtual void die() override;

    enum class MayLeaveOutFrame : u8 {
        No,
        Yes,
    };
    void finish_decode(Core::Promise<DecodedImage>&, ImageDecoder::ImageData, MayLeaveOutFrame);

    Core::EventLoop* m_creation_event_loop { &Core::EventLoop::current() };
    IPC::ReplyScope m_decodes;
    HashTable<i64> m_animation_sessions;
};

}
