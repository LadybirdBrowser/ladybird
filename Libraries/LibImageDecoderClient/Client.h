/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <ImageDecoder/ImageDecoderClientEndpoint.h>
#include <ImageDecoder/ImageDecoderServerEndpoint.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Promise.h>
#include <LibIPC/ConnectionToServer.h>
#include <LibIPC/ReplyScope.h>

namespace ImageDecoderClient {

using DecodedImage = ImageDecoder::ImageData;

// A copy of the bytes of an image file for the decoder, which is not valid if there are none or no memory for them. The
// decoder rejects such a buffer.
Core::AnonymousBuffer share_encoded_data(ReadonlyBytes);

class Client final
    : public IPC::ConnectionToServer<ImageDecoderClientEndpoint, ImageDecoderServerEndpoint>
    , public ImageDecoderClientEndpoint {
    C_OBJECT_ABSTRACT(Client);

public:
    Client(NonnullOwnPtr<IPC::Transport>);

    NonnullRefPtr<Core::Promise<DecodedImage>> decode_image(Core::AnonymousBuffer encoded_data, Function<ErrorOr<void>(DecodedImage&)> on_resolved, Function<void(Error&)> on_rejected, Optional<Gfx::IntSize> ideal_size = {}, Optional<u64> still_frame_byte_limit = {});

    ErrorOr<Gfx::DecodedImageFrame> decode_first_frame_synchronously(Core::AnonymousBuffer encoded_data);

    // Whether no decode waits on this connection.
    bool is_idle() const { return m_decodes.is_empty(); }

    Function<void()> on_death;

private:
    void verify_event_loop() const;
    virtual void die() override;

    enum class MayLeaveOutFrame : u8 {
        No,
        Yes,
    };
    void finish_decode(Core::Promise<DecodedImage>&, DecodedImage, MayLeaveOutFrame);

    Core::EventLoop* m_creation_event_loop { &Core::EventLoop::current() };
    IPC::ReplyScope m_decodes;
};

}
