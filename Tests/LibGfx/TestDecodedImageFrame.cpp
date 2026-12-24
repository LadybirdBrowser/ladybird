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
#include <LibGfx/DecodedImageFrame.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibIPC/File.h>
#include <LibIPC/Message.h>
#include <LibTest/TestCase.h>

#ifdef AK_OS_MACOS
#    include <LibCore/MappedFile.h>
#    include <LibGfx/ImageFormats/ImageDecoder.h>

#    include <IOSurface/IOSurface.h>
#endif

static ErrorOr<Gfx::DecodedImageFrame> round_trip(IPC::MessageBuffer& message_buffer)
{
    auto data = message_buffer.take_data();
    FixedMemoryStream stream { data.span() };

    Queue<IPC::Attachment> attachments;
    for (auto& attachment : message_buffer.take_attachments())
        attachments.enqueue(move(attachment));

    IPC::Decoder decoder { stream, attachments };
    return IPC::decode<Gfx::DecodedImageFrame>(decoder);
}

static ErrorOr<Gfx::DecodedImageFrame> round_trip(Gfx::DecodedImageFrame const& frame)
{
    IPC::MessageBuffer message_buffer;
    IPC::Encoder encoder { message_buffer };
    TRY(encoder.encode(frame));
    return round_trip(message_buffer);
}

// Encodes the fields of a frame by hand, in the order that IPC::encode(Gfx::DecodedImageFrame) uses.
static ErrorOr<Gfx::DecodedImageFrame> receive_frame_over(Core::AnonymousBuffer const& buffer, Gfx::IntSize size)
{
    IPC::MessageBuffer message_buffer;
    IPC::Encoder encoder { message_buffer };
    TRY(encoder.encode(static_cast<u8>(0)));
    TRY(encoder.encode(IPC::File::adopt_handle(TRY(buffer.handle().duplicate()))));
    TRY(encoder.encode(static_cast<u64>(0)));
    TRY(encoder.encode(size));
    TRY(encoder.encode(static_cast<u32>(Gfx::BitmapFormat::BGRA8888)));
    TRY(encoder.encode(static_cast<u32>(Gfx::AlphaType::Premultiplied)));
    TRY(encoder.encode(Gfx::ColorSpace {}));
    TRY(encoder.encode(false));
    return round_trip(message_buffer);
}

TEST_CASE(ipc_decode_rejects_undersized_backing)
{
    // Issue #10036: A frame that claims to be a 50000x10 (2,000,000-byte) bitmap but ships only a 4096-byte backing buffer.
    // Decoding must fail rather than adopt the undersized buffer (and write OOB).
    auto buffer = MUST(Core::AnonymousBuffer::create_with_size(4096));
    EXPECT(receive_frame_over(buffer, { 50000, 10 }).is_error());
    EXPECT(!receive_frame_over(buffer, { 10, 10 }).is_error());
}

TEST_CASE(ipc_decode_maps_only_the_pixels_of_an_oversized_backing)
{
    // NB: The receiver keeps the pixels of a frame mapped for as long as the frame lives, so a sender must not be able to
    //     make it keep far more than the frame needs.
    auto buffer = MUST(Core::AnonymousBuffer::create_with_size(64 * MiB));
    auto frame = MUST(receive_frame_over(buffer, { 1, 1 }));
    EXPECT_EQ(frame.shared_memory().size(), sizeof(u32));
}

TEST_CASE(ipc_decode_rejects_empty_size)
{
    auto buffer = MUST(Core::AnonymousBuffer::create_with_size(4096));
    EXPECT(receive_frame_over(buffer, { 1, 0 }).is_error());
}

TEST_CASE(ipc_round_trip_maps_the_pixels_of_shareable_bitmaps)
{
    auto bitmap = MUST(Gfx::Bitmap::create_shareable(Gfx::BitmapFormat::BGRx8888, Gfx::AlphaType::Premultiplied, { 3, 2 }));
    auto received = MUST(round_trip(MUST(Gfx::DecodedImageFrame::create(*bitmap))));
    EXPECT_EQ(received.size(), bitmap->size());
    EXPECT_EQ(received.format(), Gfx::BitmapFormat::BGRx8888);

    // NB: Writing through the sender's bitmap after the fact shows that nothing was copied.
    bitmap->set_pixel(2, 1, Gfx::Color::Blue);
    EXPECT_EQ(received.bitmap_sharing_pixels()->get_pixel(2, 1), Gfx::Color::Blue);
}

#ifdef AK_OS_MACOS
static u32 surface_seed(Core::IOSurfaceHandle const& surface)
{
    return IOSurfaceGetSeed(static_cast<IOSurfaceRef>(surface.core_foundation_pointer()));
}

TEST_CASE(decoded_pixels_are_unlocked_before_sharing_the_iosurface)
{
    auto file = TRY_OR_FAIL(Core::MappedFile::map("test-inputs/png/apng-1-frame.png"sv));
    auto decoder = TRY_OR_FAIL(Gfx::ImageDecoder::create(file->bytes()));
    auto frame = TRY_OR_FAIL(decoder->frame(0));
    frame.image->set_alpha_type_destructive(Gfx::AlphaType::Premultiplied);

    auto fresh = TRY_OR_FAIL(Core::IOSurfaceHandle::try_create_with_four_bytes_per_pixel(128, 64, 'BGRA'));
    auto shared = TRY_OR_FAIL(Gfx::DecodedImageFrame::create(*frame.image));
    auto received = TRY_OR_FAIL(round_trip(shared));
    auto const* surface = received.iosurface();
    VERIFY(surface);
    EXPECT_EQ(surface_seed(*surface), surface_seed(fresh) + 1);
    VERIFY(surface->lock_read_only());
    EXPECT_EQ(received.bitmap_sharing_pixels()->get_pixel(64, 32), Gfx::Color(117, 252, 76));
    surface->unlock_read_only();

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
