/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/MemoryStream.h>
#include <AK/Queue.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/BitmapSequence.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibIPC/Message.h>
#include <LibTest/TestCase.h>

#ifdef AK_OS_MACOS
#    include <LibCore/MappedFile.h>
#    include <LibGfx/DecodedImageFrame.h>
#    include <LibGfx/ImageFormats/PNGLoader.h>

#    include <IOSurface/IOSurface.h>
#endif

static ErrorOr<Gfx::BitmapSequence> round_trip(IPC::MessageBuffer& message_buffer)
{
    auto data = message_buffer.take_data();
    FixedMemoryStream stream { data.span() };

    Queue<IPC::Attachment> attachments;
    for (auto& attachment : message_buffer.take_attachments())
        attachments.enqueue(move(attachment));

    IPC::Decoder decoder { stream, attachments };
    return IPC::decode<Gfx::BitmapSequence>(decoder);
}

static ErrorOr<Gfx::BitmapSequence> round_trip(Gfx::BitmapSequence const& sequence)
{
    IPC::MessageBuffer message_buffer;
    IPC::Encoder encoder { message_buffer };
    TRY(encoder.encode(sequence));
    return round_trip(message_buffer);
}

TEST_CASE(ipc_decode_rejects_undersized_single_frame_backing)
{
    // Issue #10036: A single-frame BitmapSequence whose metadata describes a 50000x10 (2,000,000-byte) bitmap but ships
    // only a 4096-byte backing buffer. Decoding must fail rather than adopt the undersized buffer (and write OOB).
    constexpr size_t backing_size = 4096;
    auto buffer = MUST(Core::AnonymousBuffer::create_with_size(backing_size));

    Gfx::BitmapMetadata metadata {
        .format = Gfx::BitmapFormat::BGRA8888,
        .alpha_type = Gfx::AlphaType::Premultiplied,
        .size = Gfx::IntSize { 50000, 10 },
    };

    Vector<Optional<Gfx::BitmapMetadata>> metadata_list;
    metadata_list.append(metadata);

    // Hand-encode the wire fields in the order IPC::encode(BitmapSequence) uses. The message is internally consistent,
    // yet inconsistent with the claimed bitmap geometry — which is exactly what the decoder must catch.
    IPC::MessageBuffer message_buffer;
    IPC::Encoder encoder { message_buffer };
    MUST(encoder.encode(metadata_list));
    MUST(encoder.encode(buffer));

    EXPECT(round_trip(message_buffer).is_error());
}

TEST_CASE(ipc_decode_rejects_oversized_backing)
{
    // NB: The receiver keeps a bitmap's buffer mapped for as long as the bitmap lives, so a sender must not be able to make
    //     it keep far more than the bitmap needs.
    auto buffer = MUST(Core::AnonymousBuffer::create_with_size(64 * MiB));

    Vector<Optional<Gfx::BitmapMetadata>> metadata_list;
    metadata_list.append(Gfx::BitmapMetadata {
        .format = Gfx::BitmapFormat::BGRA8888,
        .alpha_type = Gfx::AlphaType::Premultiplied,
        .size = Gfx::IntSize { 1, 1 },
    });

    IPC::MessageBuffer message_buffer;
    IPC::Encoder encoder { message_buffer };
    MUST(encoder.encode(metadata_list));
    MUST(encoder.encode(buffer));

    EXPECT(round_trip(message_buffer).is_error());
}

TEST_CASE(ipc_decode_rejects_empty_size)
{
    auto buffer = MUST(Core::AnonymousBuffer::create_with_size(0));

    Vector<Optional<Gfx::BitmapMetadata>> metadata_list;
    metadata_list.append(Gfx::BitmapMetadata {
        .format = Gfx::BitmapFormat::BGRA8888,
        .alpha_type = Gfx::AlphaType::Premultiplied,
        .size = Gfx::IntSize { 1, 0 },
    });

    IPC::MessageBuffer message_buffer;
    IPC::Encoder encoder { message_buffer };
    MUST(encoder.encode(metadata_list));
    MUST(encoder.encode(buffer));

    EXPECT(round_trip(message_buffer).is_error());
}

TEST_CASE(ipc_round_trip_maps_the_pixels_of_shareable_bitmaps)
{
    auto first = MUST(Gfx::Bitmap::create_shareable(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, { 4, 4 }));
    auto second = MUST(Gfx::Bitmap::create_shareable(Gfx::BitmapFormat::BGRx8888, Gfx::AlphaType::Premultiplied, { 3, 2 }));

    Gfx::BitmapSequence sequence;
    sequence.bitmaps.append(first);
    sequence.bitmaps.append(nullptr);
    sequence.bitmaps.append(second);
    auto received = MUST(round_trip(sequence));

    EXPECT_EQ(received.bitmaps.size(), 3u);
    EXPECT(!received.bitmaps[1]);
    EXPECT_EQ(received.bitmaps[0]->size(), first->size());
    EXPECT_EQ(received.bitmaps[2]->size(), second->size());
    EXPECT_EQ(received.bitmaps[2]->format(), Gfx::BitmapFormat::BGRx8888);

    // NB: Writing through the sender's bitmaps after the fact shows that nothing was copied.
    first->set_pixel(1, 2, Gfx::Color::Red);
    second->set_pixel(2, 1, Gfx::Color::Blue);
    EXPECT_EQ(received.bitmaps[0]->get_pixel(1, 2), Gfx::Color::Red);
    EXPECT_EQ(received.bitmaps[2]->get_pixel(2, 1), Gfx::Color::Blue);
}

#ifdef AK_OS_MACOS
static u32 surface_seed(Core::IOSurfaceHandle const& surface)
{
    return IOSurfaceGetSeed(static_cast<IOSurfaceRef>(surface.core_foundation_pointer()));
}

TEST_CASE(decoded_pixels_are_unlocked_before_sharing_the_iosurface)
{
    auto file = TRY_OR_FAIL(Core::MappedFile::map("test-inputs/png/apng-1-frame.png"sv));
    auto decoder = TRY_OR_FAIL(Gfx::PNGImageDecoderPlugin::create(file->bytes()));
    auto frame = TRY_OR_FAIL(decoder->frame(0));
    frame.image->set_alpha_type_destructive(Gfx::AlphaType::Premultiplied);

    auto fresh = TRY_OR_FAIL(Core::IOSurfaceHandle::try_create_with_four_bytes_per_pixel(128, 64, 'BGRA'));
    auto received = TRY_OR_FAIL(round_trip(Gfx::BitmapSequence { { frame.image } }));
    auto const& bitmap = *received.bitmaps[0];
    auto const* surface = bitmap.iosurface_for_sharing();
    VERIFY(surface);
    EXPECT_EQ(surface_seed(*surface), surface_seed(fresh) + 1);
    VERIFY(surface->lock_read_only());
    EXPECT_EQ(bitmap.get_pixel(64, 32), Gfx::Color(117, 252, 76));
    surface->unlock_read_only();

    auto shared = TRY_OR_FAIL(Gfx::DecodedImageFrame::create(*frame.image));
    VERIFY(shared.iosurface());
    EXPECT_EQ(shared.iosurface()->id(), surface->id());
    EXPECT_EQ(surface_seed(*surface), surface_seed(fresh) + 1);
}

TEST_CASE(copy_to_decoded_image_frame_unlocks_the_iosurface)
{
    auto bitmap = TRY_OR_FAIL(Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, { 65, 65 }));
    bitmap->set_pixel(64, 64, Gfx::Color::Red);
    auto copy = TRY_OR_FAIL(bitmap->to_bitmap_shareable_with_gpu_access());
    auto frame = TRY_OR_FAIL(Gfx::DecodedImageFrame::create(*copy));
    auto const* surface = frame.iosurface();
    VERIFY(surface);
    auto fresh = TRY_OR_FAIL(Core::IOSurfaceHandle::try_create_with_four_bytes_per_pixel(65, 65, 'BGRA'));
    EXPECT_EQ(surface_seed(*surface), surface_seed(fresh) + 1);
    VERIFY(surface->lock_read_only());
    EXPECT_EQ(frame.bitmap_sharing_pixels()->get_pixel(64, 64), Gfx::Color::Red);
    surface->unlock_read_only();
}
#endif

TEST_CASE(ipc_round_trip_copies_private_bitmaps)
{
    auto bitmap = MUST(Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, { 4, 4 }));
    bitmap->set_pixel(3, 0, Gfx::Color::Green);

    Gfx::BitmapSequence sequence;
    sequence.bitmaps.append(bitmap);
    auto received = MUST(round_trip(sequence));

    EXPECT_EQ(received.bitmaps.size(), 1u);
    EXPECT(received.bitmaps[0]->anonymous_buffer().is_valid());
    EXPECT_EQ(received.bitmaps[0]->get_pixel(3, 0), Gfx::Color::Green);
}

TEST_CASE(create_with_anonymous_buffer_rejects_undersized_buffer)
{
    auto buffer = MUST(Core::AnonymousBuffer::create_with_size(4096));
    auto result = Gfx::Bitmap::create_with_anonymous_buffer(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, move(buffer), Gfx::IntSize { 50000, 10 });
    EXPECT(result.is_error());
}

TEST_CASE(create_with_anonymous_buffer_accepts_correctly_sized_buffer)
{
    Gfx::IntSize size { 64, 64 };
    auto required = Gfx::Bitmap::size_in_bytes(Gfx::Bitmap::minimum_pitch(size.width(), Gfx::BitmapFormat::BGRA8888), size.height());
    auto buffer = MUST(Core::AnonymousBuffer::create_with_size(required));
    auto bitmap = Gfx::Bitmap::create_with_anonymous_buffer(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, move(buffer), size);
    EXPECT(!bitmap.is_error());
}

TEST_CASE(create_with_raw_data_rejects_undersized_data)
{
    Array<u8, 16> tiny {};
    auto result = Gfx::Bitmap::create_with_raw_data(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, tiny, Gfx::IntSize { 50000, 10 });
    EXPECT(result.is_error());
}
