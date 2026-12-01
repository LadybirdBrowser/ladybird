/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <ImageDecoder/ConnectionFromClient.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/EventLoop.h>
#include <LibCore/MappedFile.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/ImageFormats/ImageDecoder.h>
#include <LibIPC/ConnectionToServer.h>
#include <LibIPC/Transport.h>
#include <LibTest/TestCase.h>

namespace {

class RecordingClient final
    : public IPC::ConnectionToServer<ImageDecoderClientEndpoint, ImageDecoderServerEndpoint>
    , public ImageDecoderClientEndpoint {
    C_OBJECT_ABSTRACT(RecordingClient);

public:
    explicit RecordingClient(NonnullOwnPtr<IPC::Transport> transport)
        : IPC::ConnectionToServer<ImageDecoderClientEndpoint, ImageDecoderServerEndpoint>(*this, move(transport))
    {
    }

    Optional<i64> session_id;
    Vector<RefPtr<Gfx::Bitmap>> animation_frames;
    bool failed { false };

private:
    virtual void did_decode_image(i64, bool, u32, Gfx::BitmapSequence, Vector<u32>, Gfx::FloatPoint, Gfx::ColorSpace, i64 session_id, Optional<Gfx::GainMap>, Gfx::IntSize, bool) override
    {
        this->session_id = session_id;
    }

    virtual void did_fail_to_decode_image(i64, String) override { failed = true; }

    virtual void did_decode_animation_frames(i64, Gfx::BitmapSequence bitmaps) override
    {
        animation_frames = move(bitmaps.bitmaps);
    }

    virtual void did_fail_animation_decode(i64, String) override { failed = true; }
};

}

TEST_CASE(animation_frames_are_decoded_from_a_copy_of_the_shared_buffer)
{
    Core::EventLoop event_loop;
    ImageDecoder::ConnectionFromClient::set_is_held_open_by_browser(ImageDecoder::ConnectionFromClient::IsHeldOpenByBrowser::Yes);

    auto paired = MUST(IPC::Transport::create_paired());
    (void)ImageDecoder::ConnectionFromClient::construct(MUST(paired.remote_handle.create_transport()));
    auto client = adopt_ref(*new RecordingClient(move(paired.local)));

    auto image_file = MUST(Core::MappedFile::map("../LibGfx/test-inputs/webp/extended-lossless-animated.webp"sv));
    auto local_decoder = MUST(Gfx::ImageDecoder::try_create_for_raw_bytes(image_file->bytes()));
    VERIFY(local_decoder->frame_count() > 1);
    auto expected_second_frame = MUST(local_decoder->frame(1)).image;
    expected_second_frame->set_alpha_type_destructive(Gfx::AlphaType::Premultiplied);

    auto shared_buffer = MUST(Core::AnonymousBuffer::create_with_size(image_file->bytes().size()));
    image_file->bytes().copy_to({ shared_buffer.data<u8>(), shared_buffer.size() });
    client->async_decode_image(shared_buffer, {}, {}, 0);
    event_loop.spin_until([&] { return client->session_id.has_value() || client->failed; });
    VERIFY(!client->failed);
    VERIFY(*client->session_id != 0);

    memset(shared_buffer.data<u8>(), 0, shared_buffer.size());
    client->async_request_animation_frames(*client->session_id, 1, 1);
    event_loop.spin_until([&] { return !client->animation_frames.is_empty() || client->failed; });

    EXPECT(!client->failed);
    EXPECT_EQ(client->animation_frames.size(), 1u);
    if (client->animation_frames.size() == 1 && client->animation_frames[0]) {
        auto const& frame = *client->animation_frames[0];
        EXPECT_EQ(frame.size(), expected_second_frame->size());
        EXPECT(ReadonlyBytes { frame.scanline_u8(0), frame.size_in_bytes() } == ReadonlyBytes { expected_second_frame->scanline_u8(0), expected_second_frame->size_in_bytes() });
    }
}
