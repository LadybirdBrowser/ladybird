/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Checked.h>
#include <AK/Math.h>
#include <AK/MemoryStream.h>
#include <AK/Queue.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibIPC/File.h>
#include <LibIPC/RawAttachment.h>
#include <RustFFI.h>

extern "C" {
void* ladybird_gfx_decoded_image_frame_retain(void const*, Gfx::FFI::FfiImageFrameSnapshot*);
void ladybird_gfx_decoded_image_frame_release(void*);
void* ladybird_gfx_decoded_image_frame_receive(ReadonlyBytes, ReadonlySpan<IPC::RawAttachment>, u64 id);
void ladybird_gfx_decoded_image_frame_send(void const*, void* receiver, void (*receive)(void*, ReadonlyBytes, ReadonlySpan<IPC::RawAttachment>));
u64 ladybird_gfx_decoded_image_frame_allocate_id();
void ladybird_gfx_decoded_image_frame_set_destruction_observer(void (*)(u64 id, void const* identity));
}

static_assert(to_underlying(Gfx::BitmapFormat::BGRx8888) == 1);
static_assert(to_underlying(Gfx::BitmapFormat::BGRA8888) == 2);
static_assert(to_underlying(Gfx::BitmapFormat::RGBx8888) == 3);
static_assert(to_underlying(Gfx::BitmapFormat::RGBA8888) == 4);
static_assert(to_underlying(Gfx::AlphaType::Unpremultiplied) == 1);

extern "C" void* ladybird_gfx_decoded_image_frame_retain(void const* frame, Gfx::FFI::FfiImageFrameSnapshot* out_snapshot)
{
    VERIFY(frame);
    VERIFY(out_snapshot);
    auto const& typed_frame = *static_cast<Gfx::DecodedImageFrame const*>(frame);
    auto const* gain_map = typed_frame.gain_map();
    bool brightens = gain_map && gain_map->metadata.base_hdr_headroom < gain_map->metadata.alternate_hdr_headroom;
    *out_snapshot = {
        .id = typed_frame.id(),
        .identity = &typed_frame.identity(),
        .width = typed_frame.width(),
        .height = typed_frame.height(),
        .bitmap_format_value = to_underlying(typed_frame.format()),
        .alpha_type_value = to_underlying(typed_frame.alpha_type()),
        .pixels = typed_frame.pixels().data(),
        .pitch = typed_frame.pitch(),
        .gain_map_headroom = brightens ? AK::exp2(gain_map->metadata.alternate_hdr_headroom) : 1.f,
    };
    return new Gfx::DecodedImageFrame(typed_frame);
}

extern "C" void ladybird_gfx_decoded_image_frame_release(void* frame)
{
    delete static_cast<Gfx::DecodedImageFrame*>(frame);
}

extern "C" void* ladybird_gfx_decoded_image_frame_receive(ReadonlyBytes bytes, ReadonlySpan<IPC::RawAttachment> raw_attachments, u64 id)
{
    auto frame = Gfx::DecodedImageFrame::receive_from_rust(bytes, raw_attachments);
    if (frame.is_error()) {
        dbgln("Could not map a decoded image: {}", frame.error());
        return nullptr;
    }
    return new Gfx::DecodedImageFrame(id != 0 ? frame.value().with_id(id) : frame.release_value());
}

extern "C" void ladybird_gfx_decoded_image_frame_send(void const* frame, void* receiver, void (*receive)(void*, ReadonlyBytes, ReadonlySpan<IPC::RawAttachment>))
{
    IPC::MessageBuffer buffer;
    IPC::Encoder encoder { buffer };
    MUST(encoder.encode(*static_cast<Gfx::DecodedImageFrame const*>(frame)));
    receive(receiver, buffer.data(), IPC::release_raw_attachments(buffer.take_attachments()));
}

extern "C" u64 ladybird_gfx_decoded_image_frame_allocate_id()
{
    return Gfx::DecodedImageFrame::allocate_id();
}

static Atomic<void (*)(u64 id, void const* identity)> s_destruction_observer { nullptr };

extern "C" void ladybird_gfx_decoded_image_frame_set_destruction_observer(void (*observer)(u64 id, void const* identity))
{
    s_destruction_observer.store(observer, AK::MemoryOrder::memory_order_release);
}

namespace Gfx {

DecodedImageFrame::SharedIdentity::~SharedIdentity()
{
    if (auto observer = s_destruction_observer.load(AK::MemoryOrder::memory_order_acquire))
        observer(m_id, this);
}

u64 DecodedImageFrame::allocate_id()
{
    static Atomic<u64> s_next_id { 1 };
    return s_next_id.fetch_add(1, AK::MemoryOrder::memory_order_relaxed);
}

ErrorOr<DecodedImageFrame> DecodedImageFrame::create_over_shared_memory(Core::AnonymousBuffer shared_memory, size_t offset_of_pixels, IntSize size, BitmapFormat format, AlphaType alpha_type, ColorSpace color_space)
{
    if (!is_valid_bitmap_format(to_underlying(format)))
        return Error::from_string_literal("Gfx::DecodedImageFrame format is invalid");
    if (size.is_empty() || Bitmap::size_would_overflow(format, size))
        return Error::from_string_literal("Gfx::DecodedImageFrame size is invalid");

    auto size_of_pixels = Bitmap::size_in_bytes(Bitmap::minimum_pitch(size.width(), format), size.height());
    if (offset_of_pixels % alignof(RawPixel) != 0 || offset_of_pixels > shared_memory.size() || size_of_pixels > shared_memory.size() - offset_of_pixels)
        return Error::from_string_literal("Gfx::DecodedImageFrame pixels are outside of the shared memory");

    return DecodedImageFrame { move(shared_memory), offset_of_pixels, size, format, alpha_type, move(color_space) };
}

#ifdef AK_OS_MACOS
static u32 iosurface_pixel_format_of(BitmapFormat format)
{
    switch (format) {
    case BitmapFormat::BGRx8888:
    case BitmapFormat::BGRA8888:
        return 'BGRA';
    case BitmapFormat::RGBx8888:
    case BitmapFormat::RGBA8888:
        return 'RGBA';
    case BitmapFormat::Invalid:
        break;
    }
    VERIFY_NOT_REACHED();
}

static ErrorOr<void> validate_iosurface_holds_pixels_of(Core::IOSurfaceHandle const& iosurface, BitmapFormat format, IntSize size)
{
    if (!is_valid_bitmap_format(to_underlying(format)))
        return Error::from_string_literal("Gfx::DecodedImageFrame IOSurface format is invalid");
    if (size.is_empty() || Bitmap::size_would_overflow(format, size))
        return Error::from_string_literal("Gfx::DecodedImageFrame IOSurface size is invalid");
    if (iosurface.plane_count() != 0 || iosurface.bytes_per_element() != 4 || iosurface.pixel_format() != iosurface_pixel_format_of(format))
        return Error::from_string_literal("Gfx::DecodedImageFrame IOSurface does not hold pixels of its format");
    if (iosurface.width() != static_cast<size_t>(size.width()) || iosurface.height() != static_cast<size_t>(size.height()))
        return Error::from_string_literal("Gfx::DecodedImageFrame IOSurface is not of its size");

    auto bytes_per_row = iosurface.bytes_per_row();
    if (bytes_per_row < Bitmap::minimum_pitch(size.width(), format) || bytes_per_row % alignof(RawPixel) != 0)
        return Error::from_string_literal("Gfx::DecodedImageFrame IOSurface rows are invalid");
    Checked<size_t> size_of_pixels = bytes_per_row;
    size_of_pixels *= static_cast<size_t>(size.height());
    if (size_of_pixels.has_overflow() || size_of_pixels.value() > iosurface.alloc_size())
        return Error::from_string_literal("Gfx::DecodedImageFrame IOSurface rows are outside of its memory");
    if (!iosurface.data())
        return Error::from_string_literal("Gfx::DecodedImageFrame IOSurface is not mapped");
    return {};
}

// Copies the pixels into memory that the GPU can sample without another copy.
static ErrorOr<Core::IOSurfaceHandle> copy_to_iosurface(Bitmap const& bitmap)
{
    // NB: The rows of a surface only a few pixels wide are mostly padding, which would take more memory than shared
    //     memory and a copy of it on the GPU take together.
    auto row_size = Bitmap::minimum_pitch(bitmap.width(), bitmap.format());
    if (Core::IOSurfaceHandle::bytes_per_row_aligned_as_the_system_aligns_it(row_size) > 2 * row_size)
        return Error::from_string_literal("Gfx::DecodedImageFrame IOSurface rows would be mostly padding");

    auto iosurface = TRY(Core::IOSurfaceHandle::try_create_with_four_bytes_per_pixel(bitmap.width(), bitmap.height(), iosurface_pixel_format_of(bitmap.format())));
    TRY(validate_iosurface_holds_pixels_of(iosurface, bitmap.format(), bitmap.size()));
    if (!iosurface.lock_for_writing())
        return Error::from_string_literal("Gfx::DecodedImageFrame IOSurface cannot be written to");
    for (int y = 0; y < bitmap.height(); ++y)
        memcpy(static_cast<u8*>(iosurface.data()) + y * iosurface.bytes_per_row(), bitmap.scanline_u8(y), row_size);
    iosurface.unlock_after_writing();
    return iosurface;
}

ErrorOr<DecodedImageFrame> DecodedImageFrame::create_over_iosurface(Core::IOSurfaceHandle iosurface, IntSize size, BitmapFormat format, AlphaType alpha_type, ColorSpace color_space)
{
    TRY(validate_iosurface_holds_pixels_of(iosurface, format, size));
    auto shared_iosurface = TRY(adopt_nonnull_ref_or_enomem(new (nothrow) SharedIOSurface(move(iosurface))));
    return DecodedImageFrame { move(shared_iosurface), size, format, alpha_type, move(color_space) };
}
#endif

ErrorOr<DecodedImageFrame> DecodedImageFrame::create(Bitmap const& bitmap, ColorSpace color_space)
{
    if (bitmap.size().is_empty())
        return Error::from_string_literal("Gfx::DecodedImageFrame size is invalid");

#ifdef AK_OS_MACOS
    if (!bitmap.anonymous_buffer().is_valid()) {
        if (auto iosurface = copy_to_iosurface(bitmap); !iosurface.is_error())
            return create_over_iosurface(iosurface.release_value(), bitmap.size(), bitmap.format(), bitmap.alpha_type(), move(color_space));
    }
#endif
    auto shareable_bitmap = TRY(bitmap.to_bitmap_backed_by_anonymous_buffer());
    return create_over_shared_memory(shareable_bitmap->anonymous_buffer(), 0, bitmap.size(), bitmap.format(), bitmap.alpha_type(), move(color_space));
}

ErrorOr<DecodedImageFrame> DecodedImageFrame::receive_from_rust(ReadonlyBytes bytes, ReadonlySpan<IPC::RawAttachment> raw_attachments)
{
    FixedMemoryStream stream { bytes };
    Queue<IPC::Attachment> attachments;
    for (auto& attachment : IPC::adopt_raw_attachments(raw_attachments))
        attachments.enqueue(move(attachment));
    IPC::Decoder decoder { stream, attachments };
    return decoder.decode<DecodedImageFrame>();
}

DecodedImageFrame DecodedImageFrame::with_id(u64 id) const
{
    auto frame = *this;
    frame.m_identity = adopt_ref(*new SharedIdentity(id));
    frame.m_identity->m_gain_map = m_identity->m_gain_map;
    return frame;
}

DecodedImageFrame DecodedImageFrame::without_gain_map() const
{
    auto frame = *this;
    frame.m_identity = adopt_ref(*new SharedIdentity(allocate_id()));
    return frame;
}

DecodedImageFrame DecodedImageFrame::with_pixels_reinterpreted_in(ColorSpace color_space, Optional<AlphaType> alpha_type) const
{
    auto frame = with_id(allocate_id());
    frame.m_color_space = move(color_space);
    frame.m_alpha_type = alpha_type.value_or(m_alpha_type);
    return frame;
}

void DecodedImageFrame::set_gain_map(NonnullRefPtr<DecodedGainMap const> gain_map)
{
    m_identity->m_gain_map = move(gain_map);
}

NonnullRefPtr<Bitmap const> DecodedImageFrame::bitmap_sharing_pixels() const
{
#ifdef AK_OS_MACOS
    if (m_iosurface)
        return MUST(Bitmap::create_wrapper(m_format, m_alpha_type, m_size, m_pitch, const_cast<u8*>(m_pixels), [iosurface = m_iosurface] { }));
#endif
    if (m_offset_of_pixels == 0)
        return MUST(Bitmap::create_with_anonymous_buffer(m_format, m_alpha_type, m_shared_memory, m_size));
    return MUST(Bitmap::create_wrapper(m_format, m_alpha_type, m_size, pitch(), const_cast<u8*>(pixels().data()), [shared_memory = m_shared_memory] { }));
}

}

namespace IPC {

enum class DecodedImageFramePixelStorage : u8 {
    SharedMemory,
    IOSurface,
};

static ErrorOr<void> encode_pixel_storage(Encoder& encoder, Gfx::DecodedImageFrame const& frame)
{
#ifdef AK_OS_MACOS
    if (auto const* iosurface = frame.iosurface()) {
        TRY(encoder.encode(to_underlying(DecodedImageFramePixelStorage::IOSurface)));
        TRY(encoder.append_attachment(Attachment::from_mach_port(iosurface->create_mach_port(), Core::MachPort::MessageRight::MoveSend)));
        return {};
    }
#endif
    TRY(encoder.encode(to_underlying(DecodedImageFramePixelStorage::SharedMemory)));
    TRY(encoder.encode(IPC::File::adopt_handle(TRY(frame.shared_memory().handle().duplicate()))));
    TRY(encoder.encode(static_cast<u64>(frame.offset_of_pixels())));
    return {};
}

static ErrorOr<void> encode_pixels_of_frame(Encoder& encoder, Gfx::DecodedImageFrame const& frame)
{
    TRY(encode_pixel_storage(encoder, frame));
    TRY(encoder.encode(frame.size()));
    TRY(encoder.encode(static_cast<u32>(frame.format())));
    TRY(encoder.encode(static_cast<u32>(frame.alpha_type())));
    TRY(encoder.encode(frame.color_space()));
    return {};
}

template<>
ErrorOr<void> encode(Encoder& encoder, Gfx::DecodedImageFrame const& frame)
{
    TRY(encode_pixels_of_frame(encoder, frame));
    auto const* gain_map = frame.gain_map();
    TRY(encoder.encode(gain_map != nullptr));
    if (gain_map) {
        TRY(encoder.encode(gain_map->metadata));
        TRY(encode_pixels_of_frame(encoder, gain_map->image));
    }
    return {};
}

static ErrorOr<Gfx::DecodedImageFrame> decode_frame_pixels(Decoder& decoder)
{
    Optional<IPC::File> shared_memory_file;
    u64 offset_of_pixels = 0;
#ifdef AK_OS_MACOS
    Optional<Core::IOSurfaceHandle> iosurface;
#endif
    auto pixel_storage = TRY(decoder.decode<UnderlyingType<DecodedImageFramePixelStorage>>());
    if (pixel_storage == to_underlying(DecodedImageFramePixelStorage::IOSurface)) {
#ifdef AK_OS_MACOS
        auto attachment = TRY(decoder.attachments().try_dequeue());
        if (attachment.message_right() != Core::MachPort::MessageRight::MoveSend)
            return Error::from_string_literal("IPC: Gfx::DecodedImageFrame IOSurface attachment is not a moved send right");
        iosurface = TRY(Core::IOSurfaceHandle::from_mach_port(attachment.release_mach_port()));
#else
        return Error::from_string_literal("IPC: This platform has no Gfx::DecodedImageFrame IOSurfaces to decode");
#endif
    } else if (pixel_storage == to_underlying(DecodedImageFramePixelStorage::SharedMemory)) {
        shared_memory_file = TRY(decoder.decode<IPC::File>());
        offset_of_pixels = TRY(decoder.decode<u64>());
    } else {
        return Error::from_string_literal("IPC: Invalid Gfx::DecodedImageFrame pixel storage");
    }

    auto size = TRY(decoder.decode<Gfx::IntSize>());
    if (size.is_empty())
        return Error::from_string_literal("IPC: Invalid Gfx::DecodedImageFrame size");

    auto raw_format = TRY(decoder.decode<u32>());
    if (!Gfx::is_valid_bitmap_format(raw_format))
        return Error::from_string_literal("IPC: Invalid Gfx::DecodedImageFrame format");
    auto format = static_cast<Gfx::BitmapFormat>(raw_format);
    if (Gfx::Bitmap::size_would_overflow(format, size))
        return Error::from_string_literal("IPC: Gfx::DecodedImageFrame size overflow");

    auto raw_alpha_type = TRY(decoder.decode<u32>());
    if (!Gfx::is_valid_alpha_type(raw_alpha_type))
        return Error::from_string_literal("IPC: Invalid Gfx::DecodedImageFrame alpha type");
    auto alpha_type = static_cast<Gfx::AlphaType>(raw_alpha_type);

    auto color_space = TRY(decoder.decode<Gfx::ColorSpace>());

#ifdef AK_OS_MACOS
    if (iosurface.has_value())
        return Gfx::DecodedImageFrame::create_over_iosurface(iosurface.release_value(), size, format, alpha_type, move(color_space));
#endif

    Checked<u64> end_of_pixels = offset_of_pixels;
    end_of_pixels += Gfx::Bitmap::size_in_bytes(Gfx::Bitmap::minimum_pitch(size.width(), format), size.height());
    if (end_of_pixels.has_overflow())
        return Error::from_string_literal("IPC: Gfx::DecodedImageFrame pixels overflow");

    auto shared_memory = TRY(Core::AnonymousBuffer::create_from_handle(shared_memory_file->take_handle(), static_cast<size_t>(end_of_pixels.value())));
    TRY(shared_memory.validate_backing_size());
    return Gfx::DecodedImageFrame::create_over_shared_memory(move(shared_memory), static_cast<size_t>(offset_of_pixels), size, format, alpha_type, move(color_space));
}

template<>
ErrorOr<Gfx::DecodedImageFrame> decode(Decoder& decoder)
{
    auto frame = TRY(decode_frame_pixels(decoder));
    if (TRY(decoder.decode<bool>())) {
        auto metadata = TRY(decoder.decode<Gfx::GainMapMetadata>());
        auto image = TRY(decode_frame_pixels(decoder));
        if (image.format() != Gfx::BitmapFormat::BGRx8888)
            return Error::from_string_literal("IPC: Invalid decoded gain map format");
        frame.set_gain_map(TRY(adopt_nonnull_ref_or_enomem(new (nothrow) Gfx::DecodedGainMap(move(image), metadata))));
    }
    return frame;
}

}
