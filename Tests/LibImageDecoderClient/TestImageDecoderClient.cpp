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

static Gfx::BitmapSequence bitmaps(size_t count)
{
    Gfx::BitmapSequence sequence;
    for (size_t i = 0; i < count; ++i)
        sequence.bitmaps.append(MUST(Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, { 1, 1 })));
    return sequence;
}

enum class IsAnimated : u8 {
    No,
    Yes,
};

static bool reply_is_accepted(Gfx::BitmapSequence sequence, Vector<u32> durations, IsAnimated is_animated = IsAnimated::No)
{
    Core::EventLoop event_loop;
    auto paired = MUST(IPC::Transport::create_paired());
    auto client = adopt_ref(*new ImageDecoderClient::Client(move(paired.local)));
    auto server = MUST(paired.remote_handle.create_transport());
    auto promise = client->decode_image(ImageDecoderClient::share_encoded_data("x"sv.bytes()), {}, {});
    ImageDecoder::ImageData image { is_animated == IsAnimated::Yes, 0, move(sequence), move(durations), { 1, 1 }, {}, {}, { 1, 1 }, false };
    auto buffer = MUST(Messages::ImageDecoderServer::DecodeImageResponse::static_encode(image));
    buffer.set_request_id(1);
    MUST(buffer.transfer_message(*server));
    event_loop.spin_until([&] { return promise->is_resolved() || promise->is_rejected(); });
    client->shutdown();
    return promise->is_resolved();
}

TEST_CASE(well_formed_replies_are_accepted)
{
    EXPECT(reply_is_accepted(bitmaps(1), { 0 }));
    EXPECT(reply_is_accepted(bitmaps(2), { 10, 20 }));

    // An animated image comes with every frame's duration but only the first bitmap.
    EXPECT(reply_is_accepted(bitmaps(1), { 10, 20, 30 }, IsAnimated::Yes));
}

TEST_CASE(a_reply_without_bitmaps_is_refused)
{
    EXPECT(!reply_is_accepted(bitmaps(0), {}));
    EXPECT(!reply_is_accepted(bitmaps(0), { 10, 20 }, IsAnimated::Yes));
}

TEST_CASE(a_reply_without_a_duration_for_every_bitmap_is_refused)
{
    EXPECT(!reply_is_accepted(bitmaps(2), { 10 }));
    EXPECT(!reply_is_accepted(bitmaps(1), { 10, 20 }));
    EXPECT(!reply_is_accepted(bitmaps(1), { 10 }, IsAnimated::Yes));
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
