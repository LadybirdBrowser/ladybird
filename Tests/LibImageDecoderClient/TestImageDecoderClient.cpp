/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibCore/System.h>
#include <LibGfx/Bitmap.h>
#include <LibIPC/Transport.h>
#include <LibImageDecoderClient/Client.h>
#include <LibTest/TestCase.h>

// The decoder parses untrusted data, so a reply that does not add up must fail its request, not the client.

enum class HasFrame : u8 {
    No,
    Yes,
};

static bool reply_is_accepted(HasFrame has_frame, Vector<u32> frame_durations, Optional<u64> still_frame_byte_limit = {})
{
    Core::EventLoop event_loop;
    auto paired = MUST(IPC::Transport::create_paired());
    auto client = adopt_ref(*new ImageDecoderClient::Client(move(paired.local)));
    auto server = MUST(paired.remote_handle.create_transport());
    auto promise = client->decode_image(ImageDecoderClient::share_encoded_data("x"sv.bytes()), {}, {}, {}, still_frame_byte_limit);
    ImageDecoder::ImageData image { {}, move(frame_durations), 0, { 1, 1 }, false };
    if (has_frame == HasFrame::Yes)
        image.first_frame = MUST(Gfx::DecodedImageFrame::create(MUST(Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, { 1, 1 }))));
    auto buffer = MUST(Messages::ImageDecoderServer::DecodeImageResponse::static_encode(image));
    buffer.set_request_id(1);
    MUST(buffer.transfer_message(*server));
    event_loop.spin_until([&] { return promise->is_resolved() || promise->is_rejected(); });
    client->shutdown();
    return promise->is_resolved();
}

TEST_CASE(well_formed_replies_are_accepted)
{
    EXPECT(reply_is_accepted(HasFrame::Yes, { 0 }));

    // An animated image comes with every frame's duration but only the first frame.
    EXPECT(reply_is_accepted(HasFrame::Yes, { 10, 20, 30 }));
}

TEST_CASE(only_the_frame_of_a_still_image_is_left_out_and_only_with_a_limit)
{
    EXPECT(reply_is_accepted(HasFrame::No, { 0 }, 1));
    EXPECT(!reply_is_accepted(HasFrame::No, { 0 }));
    EXPECT(!reply_is_accepted(HasFrame::No, { 10, 20 }, 1));
}

TEST_CASE(a_reply_without_a_frame_duration_is_refused)
{
    EXPECT(!reply_is_accepted(HasFrame::Yes, {}));
    EXPECT(!reply_is_accepted(HasFrame::No, {}, 1));
}

TEST_CASE(a_dying_client_is_let_go_of_before_its_decodes_are_rejected)
{
    Core::EventLoop event_loop;
    auto paired = MUST(IPC::Transport::create_paired());
    RefPtr<ImageDecoderClient::Client> client = adopt_ref(*new ImageDecoderClient::Client(move(paired.local)));

    bool decode_was_rejected = false;
    client->on_death = [&] { client = nullptr; };

    Array<u8, 4> encoded_data {};
    (void)client->decode_image(
        ImageDecoderClient::share_encoded_data(encoded_data.span()),
        [](ImageDecoderClient::DecodedImage&) -> ErrorOr<void> { return {}; },
        [&](Error&) {
            EXPECT(!client);
            decode_was_rejected = true;
        });

    client->shutdown();
    EXPECT(decode_was_rejected);
}
