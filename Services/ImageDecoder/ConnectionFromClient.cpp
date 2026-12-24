/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/GenericShorthands.h>
#include <AK/IDAllocator.h>
#include <AK/Mutex.h>
#include <AK/NonnullRefPtr.h>
#include <ImageDecoder/ConnectionFromClient.h>
#include <ImageDecoder/ImageDecoderClientEndpoint.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Process.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/ImageFormats/ImageDecoder.h>
#include <LibGfx/ImageFormats/TIFFMetadata.h>
#include <LibThreading/ThreadPool.h>

namespace ImageDecoder {

static HashMap<int, RefPtr<ConnectionFromClient>> s_connections;
static IDAllocator s_client_ids;

static auto s_is_held_open_by_browser = ConnectionFromClient::IsHeldOpenByBrowser::No;
static size_t s_client_count { 0 };

static void exit_if_no_longer_needed()
{
    if (s_client_count == 0 && s_is_held_open_by_browser == ConnectionFromClient::IsHeldOpenByBrowser::No)
        Core::Process::terminate_immediately(0);
}

void ConnectionFromClient::set_is_held_open_by_browser(IsHeldOpenByBrowser is_held_open)
{
    s_is_held_open_by_browser = is_held_open;
    exit_if_no_longer_needed();
}

ConnectionFromClient::ConnectionFromClient(NonnullOwnPtr<IPC::Transport> transport, IsFrameClient is_frame_client)
    : IPC::ConnectionFromClient<ImageDecoderClientEndpoint, ImageDecoderServerEndpoint>(*this, move(transport), s_client_ids.allocate())
    , m_is_frame_client(is_frame_client)
{
    s_connections.set(client_id(), *this);
    if (m_is_frame_client == IsFrameClient::No)
        ++s_client_count;
}

void ConnectionFromClient::die()
{
    m_animations.clear();
    // NB: The process that connected it may have to leave this decoder to others, e.g. as it comes to host another site.
    if (auto frame_client = move(m_frame_client))
        frame_client->shutdown();

    auto client_id = this->client_id();
    s_connections.remove(client_id);
    s_client_ids.deallocate(client_id);

    if (m_is_frame_client == IsFrameClient::No)
        --s_client_count;
    exit_if_no_longer_needed();
}

static void decode_image_to_bitmaps_and_durations_with_decoder(Gfx::ImageDecoder const& decoder, Optional<Gfx::IntSize> ideal_size, Vector<RefPtr<Gfx::Bitmap>>& bitmaps, Vector<u32>& durations)
{
    bitmaps.ensure_capacity(decoder.frame_count());
    durations.ensure_capacity(decoder.frame_count());
    for (size_t i = 0; i < decoder.frame_count(); ++i) {
        auto frame_or_error = decoder.frame(i, ideal_size);
        if (frame_or_error.is_error()) {
            bitmaps.unchecked_append({});
            durations.unchecked_append(0);
        } else {
            auto frame = frame_or_error.release_value();
            frame.image->set_alpha_type_destructive(Gfx::AlphaType::Premultiplied);
            bitmaps.unchecked_append(frame.image);
            durations.unchecked_append(frame.duration);
        }
    }
}

static Optional<Gfx::GainMap> gain_map_for_single_frame(Gfx::ImageDecoder const& decoder)
{
    if (decoder.is_animated() || decoder.frame_count() != 1)
        return {};
    auto gain_map = decoder.gain_map();
    return gain_map.is_error() ? Optional<Gfx::GainMap> {} : gain_map.release_value();
}

static bool leaves_out_frame(Gfx::ImageDecoder const& decoder, Optional<u64> still_frame_byte_limit)
{
    if (!still_frame_byte_limit.has_value() || !decoder.header_tells_still_image())
        return false;
    auto size = decoder.size();
    // NB: An image too large to be decoded is decoded anyway, which fails it now rather than once its frame is needed.
    if (size.is_empty() || Gfx::Bitmap::size_would_overflow(Gfx::BitmapFormat::BGRA8888, size))
        return false;
    return Gfx::Bitmap::size_in_bytes(Gfx::Bitmap::minimum_pitch(size.width(), Gfx::BitmapFormat::BGRA8888), size.height()) >= *still_frame_byte_limit;
}

static ErrorOr<ImageData> decode_image_to_details(Core::AnonymousBuffer encoded_buffer, Optional<Gfx::IntSize> ideal_size, Optional<ByteString> const& known_mime_type, Optional<u64> still_frame_byte_limit)
{
    auto decoder = TRY(Gfx::ImageDecoder::try_create_for_raw_bytes(ReadonlyBytes { encoded_buffer.data<u8>(), encoded_buffer.size() }, known_mime_type));

    if (!decoder)
        return Error::from_string_literal("Could not find suitable image decoder plugin for data");

    if (!decoder->frame_count())
        return Error::from_string_literal("Could not decode image from encoded data");

    ImageData result {};
    result.scale = { 1, 1 };
    if (leaves_out_frame(*decoder, still_frame_byte_limit)) {
        result.natural_size = decoder->size();
        result.can_decode_at_reduced_sizes = decoder->can_decode_at_reduced_sizes();
        return result;
    }

    auto frame_count = decoder->frame_count();
    result.is_animated = decoder->is_animated() && frame_count > 1;
    result.loop_count = decoder->loop_count();

    // NB: An image that can be decoded at reduced sizes tells its color space and metadata from its header alone, so
    //     asking for them here leaves the frames to be decoded at the ideal size below.
    if (auto maybe_icc_data = decoder->color_space(); !maybe_icc_data.is_error())
        result.color_profile = maybe_icc_data.value();
    else
        dbgln("Invalid color profile: {}", maybe_icc_data.error());

    Vector<RefPtr<Gfx::Bitmap>> bitmaps;

    if (auto maybe_metadata = decoder->metadata(); maybe_metadata.has_value() && is<Gfx::ExifMetadata>(*maybe_metadata)) {
        auto const& exif = static_cast<Gfx::ExifMetadata const&>(maybe_metadata.value());
        if (exif.x_resolution().has_value() && exif.y_resolution().has_value()) {
            auto const x_resolution = exif.x_resolution()->as_double();
            auto const y_resolution = exif.y_resolution()->as_double();
            if (x_resolution < y_resolution)
                result.scale.set_y(x_resolution / y_resolution);
            else
                result.scale.set_x(y_resolution / x_resolution);
        }
    }

    if (result.is_animated) {
        // NB: A client that plays the animation opens it for the other frames.
        auto first_frame = TRY(decoder->frame(0, ideal_size));
        first_frame.image->set_alpha_type_destructive(Gfx::AlphaType::Premultiplied);
        bitmaps.append(first_frame.image);

        // NB: Some decoders only know their durations once they have decoded, so this must come after the first frame.
        result.durations.ensure_capacity(frame_count);
        for (size_t i = 0; i < frame_count; ++i)
            result.durations.unchecked_append(decoder->frame_duration(i));
    } else {
        decode_image_to_bitmaps_and_durations_with_decoder(*decoder, move(ideal_size), bitmaps, result.durations);
    }

    if (bitmaps.is_empty())
        return Error::from_string_literal("Could not decode image");

    if (bitmaps.first()) {
        result.gain_map = gain_map_for_single_frame(*decoder);
        result.natural_size = bitmaps.first()->size();
    }
    if (!result.is_animated && frame_count == 1 && decoder->can_decode_at_reduced_sizes()) {
        result.natural_size = decoder->size();
        result.can_decode_at_reduced_sizes = true;
    }
    result.bitmaps = Gfx::BitmapSequence { move(bitmaps) };

    return result;
}

void ConnectionFromClient::decode_image(IPC::BufferCopiedOnReceipt encoded_data, Optional<Gfx::IntSize> ideal_size, Optional<ByteString> mime_type, Optional<u64> still_frame_byte_limit, IPC::Reply<ImageResult> reply)
{
    auto encoded_buffer = encoded_data.buffer();
    if (!encoded_buffer.is_valid()) {
        reply("Encoded data is invalid"_string);
        return;
    }

    // NB: A client that shows many images can lose interest in one before its turn comes.
    auto job = make_ref_counted<PendingJob>();
    reply.on_cancelled([job] { job->cancel(); });

    auto& main_thread_event_loop = Core::EventLoop::current();
    Threading::ThreadPool::the().submit(
        [strong_this = NonnullRefPtr(*this), job = move(job), reply = move(reply), &main_thread_event_loop, encoded_buffer = move(encoded_buffer), ideal_size = move(ideal_size), mime_type = move(mime_type), still_frame_byte_limit]() mutable {
            if (job->is_canceled()) {
                // NB: The reply and the connection go on the thread they belong to.
                main_thread_event_loop.deferred_invoke([strong_this = move(strong_this), reply = move(reply)] { });
                return;
            }
            auto result = decode_image_to_details(move(encoded_buffer), ideal_size, mime_type, still_frame_byte_limit);

            main_thread_event_loop.deferred_invoke([strong_this = move(strong_this), reply = move(reply), result = move(result)] mutable {
                if (!strong_this->is_open())
                    return;
                if (result.is_error())
                    reply(MUST(String::formatted("Decoding failed: {}", result.error())));
                else
                    reply(result.release_value());
            });
        });
}

Messages::ImageDecoderServer::DecodeFirstFrameSynchronouslyResponse ConnectionFromClient::decode_first_frame_synchronously(IPC::BufferCopiedOnReceipt encoded_data, Optional<ByteString> mime_type)
{
    // NB: The client asks for this when it needs the pixels of an image it decoded before, either again after it
    //     discarded them or at a larger size than it has, so it is waiting on the reply and the decode runs right here
    //     instead of on the thread pool.
    auto encoded_buffer = encoded_data.buffer();
    if (!encoded_buffer.is_valid())
        return { Gfx::BitmapSequence {}, Gfx::ColorSpace {}, {} };

    auto decoder_or_error = Gfx::ImageDecoder::try_create_for_raw_bytes(ReadonlyBytes { encoded_buffer.data<u8>(), encoded_buffer.size() }, mime_type);
    if (decoder_or_error.is_error() || !decoder_or_error.value() || decoder_or_error.value()->frame_count() == 0)
        return { Gfx::BitmapSequence {}, Gfx::ColorSpace {}, {} };
    auto decoder = decoder_or_error.release_value();

    auto frame_or_error = decoder->frame(0);
    if (frame_or_error.is_error())
        return { Gfx::BitmapSequence {}, Gfx::ColorSpace {}, {} };
    auto bitmap = frame_or_error.release_value().image;
    bitmap->set_alpha_type_destructive(Gfx::AlphaType::Premultiplied);

    Gfx::ColorSpace color_space;
    if (auto maybe_color_space = decoder->color_space(); !maybe_color_space.is_error())
        color_space = maybe_color_space.release_value();

    Vector<RefPtr<Gfx::Bitmap>> bitmaps;
    bitmaps.append(move(bitmap));
    return { Gfx::BitmapSequence { move(bitmaps) }, move(color_space), gain_map_for_single_frame(*decoder) };
}

void ConnectionFromClient::open_animation(u64 animation_id, IPC::BufferCopiedOnReceipt encoded_data)
{
    auto animation = make_ref_counted<Animation>();
    animation->encoded_data = encoded_data.buffer();
    m_animations.set(animation_id, move(animation));
}

void ConnectionFromClient::close_animation(u64 animation_id)
{
    m_animations.remove(animation_id);
}

ErrorOr<Gfx::BitmapSequence> ConnectionFromClient::Animation::decode_frames(PendingJob const& job, u32 start_frame_index, u32 count, u8 reduction_denominator)
{
    MutexLocker locker { mutex };
    if (job.is_canceled())
        return Gfx::BitmapSequence {};
    if (!decoder) {
        decoder = TRY(Gfx::ImageDecoder::try_create_for_raw_bytes(encoded_data.bytes()));
        if (!decoder)
            return Error::from_string_literal("Could not find suitable image decoder plugin for data");
    }

    auto frame_count = decoder->frame_count();
    if (start_frame_index >= frame_count)
        return Error::from_string_literal("No such frame");

    Vector<RefPtr<Gfx::Bitmap>> bitmaps;
    for (size_t i = 0; i < min<size_t>(count, frame_count - start_frame_index) && !job.is_canceled(); ++i) {
        auto frame = decoder->frame(start_frame_index + i);
        if (frame.is_error()) {
            if (bitmaps.is_empty())
                return frame.release_error();
            break;
        }
        frame.value().image->set_alpha_type_destructive(Gfx::AlphaType::Premultiplied);
        bitmaps.append(TRY(Gfx::reduced_bitmap(frame.release_value().image, reduction_denominator)));
    }
    return Gfx::BitmapSequence { move(bitmaps) };
}

void ConnectionFromClient::decode_animation_frames(u64 animation_id, u32 start_frame_index, u32 count, u8 reduction_denominator, IPC::Reply<FrameResult> reply)
{
    auto animation = m_animations.find(animation_id);
    if (animation == m_animations.end()) {
        reply("No such animation"_string);
        return;
    }
    if (!first_is_one_of(reduction_denominator, 1, 2, 4, 8)) {
        reply("No such reduction"_string);
        return;
    }

    auto job = make_ref_counted<PendingJob>();
    reply.on_cancelled([job] { job->cancel(); });

    auto& main_thread_event_loop = Core::EventLoop::current();
    Threading::ThreadPool::the().submit(
        [strong_this = NonnullRefPtr(*this), animation = animation->value, job = move(job), reply = move(reply), &main_thread_event_loop, start_frame_index, count, reduction_denominator]() mutable {
            auto result = animation->decode_frames(*job, start_frame_index, count, reduction_denominator);
            main_thread_event_loop.deferred_invoke([strong_this = move(strong_this), reply = move(reply), result = move(result)] mutable {
                if (!strong_this->is_open())
                    return;
                if (result.is_error())
                    reply(MUST(String::formatted("Frame decode failed: {}", result.error())));
                else
                    reply(result.release_value());
            });
        });
}

void ConnectionFromClient::connect_frame_client(IPC::ChannelEnd<ImageDecoderServerEndpoint> client)
{
    auto frame_client = client.connect<ConnectionFromClient>(IsFrameClient::Yes);
    if (frame_client.is_error()) {
        dbgln("ImageDecoder: Could not take up a frame client: {}", frame_client.error());
        return;
    }
    if (auto last_frame_client = exchange(m_frame_client, frame_client.release_value()))
        last_frame_client->shutdown();
}

}
