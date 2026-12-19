/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/WeakPtr.h>
#include <LibMediaCodecs/VideoFrame.h>
#include <LibWeb/MediaClient/RemoteLiveSource.h>
#include <LibWeb/MediaClient/RemotePlaybackManager.h>

namespace MediaClient {

static Vector<u16> code_units_of(Utf16String const& string)
{
    auto view = string.utf16_view();
    Vector<u16> code_units;
    code_units.ensure_capacity(view.length_in_code_units());
    for (size_t i = 0; i < view.length_in_code_units(); i++)
        code_units.unchecked_append(view.code_unit_at(i));
    return code_units;
}

struct WeakSource {
    AK_ALLOC_WITH_KMALLOC;

    WeakPtr<RemoteLiveSource> source;
};

NonnullRefPtr<RemoteLiveSource> RemoteLiveSource::create_for_audio(RemotePlaybackManager const& playback_manager, u32 sample_rate, u8 channel_count, Utf16String const& label)
{
    return adopt_ref(*new RemoteLiveSource(RustFFI::media_client_live_source_create_for_audio(&playback_manager.rust_playback_manager(), sample_rate, channel_count, code_units_of(label).span())));
}

NonnullRefPtr<RemoteLiveSource> RemoteLiveSource::create_for_video(RemotePlaybackManager const& playback_manager, Utf16String const& label)
{
    return adopt_ref(*new RemoteLiveSource(RustFFI::media_client_live_source_create_for_video(&playback_manager.rust_playback_manager(), code_units_of(label).span())));
}

RemoteLiveSource::RemoteLiveSource(RustFFI::RemoteLiveSource const* source)
    : m_source(source)
    , m_added(AddedPromise::construct())
{
    RustFFI::media_client_live_source_set_callbacks(
        m_source, new WeakSource { make_weak_ptr() },
        [](void* context) {
            auto* source = static_cast<WeakSource*>(context)->source.ptr();
            if (source && source->on_keyframe_needed)
                source->on_keyframe_needed();
        },
        [](void* context, RustFFI::FfiTrack const* track) {
            if (auto* source = static_cast<WeakSource*>(context)->source.ptr())
                source->m_added->resolve(Track::from_ffi(*track));
        },
        [](void* context, RustFFI::FfiDecoderError error) {
            if (auto* source = static_cast<WeakSource*>(context)->source.ptr())
                source->m_added->reject(DecoderError::from_ffi(error));
        },
        [](void* context) { delete static_cast<WeakSource*>(context); });
}

RemoteLiveSource::~RemoteLiveSource()
{
    revoke_weak_ptrs();
    RustFFI::media_client_live_source_destroy(m_source);
}

u64 RemoteLiveSource::id() const
{
    return RustFFI::media_client_live_source_id(m_source);
}

void RemoteLiveSource::push_audio(MonotonicTime captured_at, ReadonlyBytes interleaved_samples)
{
    RustFFI::media_client_live_source_push_audio(m_source, captured_at.nanoseconds(), interleaved_samples);
}

void RemoteLiveSource::push_video_frame(Media::CodecID codec_id, bool is_keyframe, MonotonicTime captured_at, ReadonlyBytes data)
{
    RustFFI::media_client_live_source_push_video_frame(m_source, to_underlying(codec_id), is_keyframe, captured_at.nanoseconds(), data);
}

namespace {

struct HeldPicture {
    AK_ALLOC_WITH_KMALLOC;

    Media::VideoFrame frame;
    Function<void()> on_released;
};

intptr_t shared_memory_of(Core::AnonymousBuffer const& buffer)
{
#if defined(AK_OS_WINDOWS)
    return reinterpret_cast<intptr_t>(buffer.handle().native());
#else
    return buffer.fd();
#endif
}

}

bool RemoteLiveSource::takes_picture(Media::VideoFrame const& picture)
{
    // FIXME: Hand over pictures that are held in surfaces.
    return picture.storage().pixel_buffer().is_valid() && !picture.metadata().alpha_type.has_value();
}

void RemoteLiveSource::push_video_picture(Media::VideoFrame const& picture, MonotonicTime captured_at, Function<void()> on_released)
{
    if (!takes_picture(picture)) {
        on_released();
        return;
    }
    auto const& metadata = picture.metadata();
    auto buffer = picture.storage().pixel_buffer();
    auto const& cicp = metadata.color_metadata.cicp;
    RustFFI::FfiVideoPicture ffi_picture {
        .width = metadata.size.width(),
        .height = metadata.size.height(),
        .bit_depth = metadata.bit_depth,
        .subsampled_x = metadata.subsampling.x(),
        .subsampled_y = metadata.subsampling.y(),
        .color_primaries = to_underlying(cicp.color_primaries()),
        .transfer_characteristics = to_underlying(cicp.transfer_characteristics()),
        .matrix_coefficients = to_underlying(cicp.matrix_coefficients()),
        .video_full_range_flag = to_underlying(cicp.video_full_range_flag()),
        .shared_memory = shared_memory_of(buffer),
        .shared_memory_size = buffer.size(),
    };
    RustFFI::media_client_live_source_push_video_picture(
        m_source, captured_at.nanoseconds(), &ffi_picture, new HeldPicture { picture, move(on_released) },
        [](void* context) {
            auto* held_picture = static_cast<HeldPicture*>(context);
            auto on_released = move(held_picture->on_released);
            delete held_picture;
            on_released();
        });
}

void RemoteLiveSource::end()
{
    RustFFI::media_client_live_source_end(m_source);
}

void RemoteLiveSource::set_enabled(bool enabled, Optional<Gfx::IntSize> picture_size)
{
    auto size = picture_size.value_or({});
    RustFFI::media_client_live_source_set_enabled(m_source, enabled, picture_size.has_value(), size.width(), size.height());
}

}
