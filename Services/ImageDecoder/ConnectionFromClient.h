/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Atomic.h>
#include <AK/AtomicRefCounted.h>
#include <AK/HashMap.h>
#include <AK/Mutex.h>
#include <ImageDecoder/Forward.h>
#include <ImageDecoder/ImageDecoderClientEndpoint.h>
#include <ImageDecoder/ImageDecoderServerEndpoint.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibGfx/BitmapSequence.h>
#include <LibGfx/ImageFormats/ImageDecoder.h>
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/ConnectionFromClient.h>

namespace ImageDecoder {

class ConnectionFromClient final
    : public IPC::ConnectionFromClient<ImageDecoderClientEndpoint, ImageDecoderServerEndpoint> {
    C_OBJECT(ConnectionFromClient);

public:
    ~ConnectionFromClient() override = default;

    virtual void die() override;

    // The decoder exits once the Browser has let go of it and the last of the clients the Browser connected is gone.
    enum class IsHeldOpenByBrowser : u8 {
        No,
        Yes,
    };
    static void set_is_held_open_by_browser(IsHeldOpenByBrowser);

private:
    struct PendingJob : public AtomicRefCounted<PendingJob> {
        void cancel() { m_canceled.store(true, AK::MemoryOrder::memory_order_relaxed); }
        bool is_canceled() const { return m_canceled.load(AK::MemoryOrder::memory_order_relaxed); }

    private:
        Atomic<bool> m_canceled { false };
    };

    // An animation that the client opened. Its decoder is made along with the first frames that are asked for.
    struct Animation : public AtomicRefCounted<Animation> {
        ErrorOr<Gfx::BitmapSequence> decode_frames(PendingJob const&, u32 start_frame_index, u32 count, u8 reduction_denominator);

        Core::AnonymousBuffer encoded_data;
        Mutex mutex;
        RefPtr<Gfx::ImageDecoder> decoder;
    };

    // A frame client only decodes for the client that connected it. It goes along with that client, and does not keep the
    // decoder running.
    enum class IsFrameClient : u8 {
        No,
        Yes,
    };
    explicit ConnectionFromClient(NonnullOwnPtr<IPC::Transport>, IsFrameClient = IsFrameClient::No);

    virtual void decode_image(IPC::BufferCopiedOnReceipt, Optional<Gfx::IntSize> ideal_size, Optional<ByteString> mime_type, Optional<u64> still_frame_byte_limit, IPC::Reply<ImageResult>) override;
    virtual Messages::ImageDecoderServer::DecodeFirstFrameSynchronouslyResponse decode_first_frame_synchronously(IPC::BufferCopiedOnReceipt, Optional<ByteString> mime_type) override;
    virtual void open_animation(u64 animation_id, IPC::BufferCopiedOnReceipt) override;
    virtual void close_animation(u64 animation_id) override;
    virtual void decode_animation_frames(u64 animation_id, u32 start_frame_index, u32 count, u8 reduction_denominator, IPC::Reply<FrameResult>) override;
    virtual void connect_frame_client(IPC::ChannelEnd<ImageDecoderServerEndpoint>) override;

    IsFrameClient m_is_frame_client { IsFrameClient::No };

    RefPtr<ConnectionFromClient> m_frame_client;
    HashMap<u64, NonnullRefPtr<Animation>> m_animations;
};

}
