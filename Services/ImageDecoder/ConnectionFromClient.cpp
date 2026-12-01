/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Debug.h>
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

static i64 s_next_session_id { 1 };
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

ConnectionFromClient::ConnectionFromClient(NonnullOwnPtr<IPC::Transport> transport, RefPtr<ClientGroup> group)
    : IPC::ConnectionFromClient<ImageDecoderClientEndpoint, ImageDecoderServerEndpoint>(*this, move(transport), s_client_ids.allocate())
    , m_is_frame_client(group ? IsFrameClient::Yes : IsFrameClient::No)
    , m_group(group ? group.release_nonnull() : make_ref_counted<ClientGroup>())
{
    s_connections.set(client_id(), *this);
    m_group->clients.set(this);
    if (m_is_frame_client == IsFrameClient::No)
        ++s_client_count;
}

void ConnectionFromClient::die()
{
    for (auto& [_, job] : m_pending_jobs)
        job->cancel();
    m_pending_jobs.clear();

    for (auto& [_, job] : m_pending_frame_jobs)
        job->cancel();
    m_pending_frame_jobs.clear();

    m_group->clients.remove(this);
    if (m_group->clients.is_empty())
        m_group->animation_sessions.clear();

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

static ErrorOr<ConnectionFromClient::DecodeResult> decode_image_to_details(Core::AnonymousBuffer encoded_buffer, Optional<Gfx::IntSize> ideal_size, Optional<ByteString> const& known_mime_type)
{
    auto decoder = TRY(Gfx::ImageDecoder::try_create_for_raw_bytes(ReadonlyBytes { encoded_buffer.data<u8>(), encoded_buffer.size() }, known_mime_type));

    if (!decoder)
        return Error::from_string_literal("Could not find suitable image decoder plugin for data");

    if (!decoder->frame_count())
        return Error::from_string_literal("Could not decode image from encoded data");

    ConnectionFromClient::DecodeResult result;
    result.is_animated = decoder->is_animated();
    result.loop_count = decoder->loop_count();
    result.frame_count = decoder->frame_count();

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

    bool const use_streaming = result.is_animated && result.frame_count > 1;

    if (use_streaming) {
        // Clients take the first frame from here and ask for the others when they need them.
        auto first_frame = TRY(decoder->frame(0, ideal_size));
        first_frame.image->set_alpha_type_destructive(Gfx::AlphaType::Premultiplied);
        bitmaps.append(first_frame.image);

        // NB: Some decoders only know their durations once they have decoded, so this must come after the first frame.
        result.durations.ensure_capacity(result.frame_count);
        for (u32 i = 0; i < result.frame_count; ++i)
            result.durations.unchecked_append(decoder->frame_duration(i));

        // Keep decoder alive for future frame requests.
        result.decoder = decoder;
        result.encoded_data = move(encoded_buffer);
    } else {
        decode_image_to_bitmaps_and_durations_with_decoder(*decoder, move(ideal_size), bitmaps, result.durations);
    }

    if (bitmaps.is_empty())
        return Error::from_string_literal("Could not decode image");

    if (bitmaps.first()) {
        result.gain_map = gain_map_for_single_frame(*decoder);
        result.natural_size = bitmaps.first()->size();
    }
    if (!result.is_animated && result.frame_count == 1 && decoder->can_decode_at_reduced_sizes()) {
        result.natural_size = decoder->size();
        result.can_decode_at_reduced_sizes = true;
    }
    result.bitmaps = Gfx::BitmapSequence { move(bitmaps) };

    return result;
}

NonnullRefPtr<ConnectionFromClient::PendingJob> ConnectionFromClient::start_decode_image_job(i64 request_id, Core::AnonymousBuffer encoded_buffer, Optional<Gfx::IntSize> ideal_size, Optional<ByteString> mime_type)
{
    auto job = make_ref_counted<PendingJob>();
    auto& main_thread_event_loop = Core::EventLoop::current();
    Threading::ThreadPool::the().submit(
        [strong_this = NonnullRefPtr(*this), job, &main_thread_event_loop, request_id, encoded_buffer = move(encoded_buffer), ideal_size = move(ideal_size), mime_type = move(mime_type)]() mutable {
            auto result = decode_image_to_details(move(encoded_buffer), ideal_size, mime_type);

            main_thread_event_loop.deferred_invoke([strong_this = move(strong_this), job = move(job), request_id, result = move(result)] mutable {
                auto current_job = strong_this->m_pending_jobs.get(request_id);
                if (!current_job.has_value() || current_job.value() != job.ptr())
                    return;

                if (job->is_canceled()) {
                    strong_this->m_pending_jobs.remove(request_id);
                    return;
                }

                if (result.is_error()) {
                    if (strong_this->is_open())
                        strong_this->async_did_fail_to_decode_image(request_id, MUST(String::formatted("Decoding failed: {}", result.release_error())));
                    strong_this->m_pending_jobs.remove(request_id);
                    return;
                }

                auto result_value = result.release_value();
                i64 session_id = 0;

                if (result_value.decoder) {
                    // This is a streaming animated decode. Create a session.
                    session_id = s_next_session_id++;
                    auto session = make_ref_counted<AnimationSession>();
                    session->encoded_data = move(result_value.encoded_data);
                    session->decoder = move(result_value.decoder);
                    session->frame_count = result_value.frame_count;
                    strong_this->m_group->animation_sessions.set(session_id, move(session));
                }

                strong_this->async_did_decode_image(request_id, result_value.is_animated, result_value.loop_count, move(result_value.bitmaps), move(result_value.durations), result_value.scale, move(result_value.color_profile), session_id, move(result_value.gain_map), result_value.natural_size, result_value.can_decode_at_reduced_sizes);
                strong_this->m_pending_jobs.remove(request_id);
            });
        });

    return job;
}

void ConnectionFromClient::decode_image(IPC::BufferCopiedOnReceipt encoded_data, Optional<Gfx::IntSize> ideal_size, Optional<ByteString> mime_type, i64 request_id)
{
    auto encoded_buffer = encoded_data.buffer();
    if (!encoded_buffer.is_valid()) {
        dbgln_if(IMAGE_DECODER_DEBUG, "Encoded data is invalid");
        async_did_fail_to_decode_image(request_id, "Encoded data is invalid"_string);
        return;
    }

    if (m_pending_jobs.contains(request_id)) {
        m_pending_jobs.take(request_id).value()->cancel();
        did_misbehave("Duplicate decode request id");
        return;
    }

    m_pending_jobs.set(request_id, start_decode_image_job(request_id, move(encoded_buffer), ideal_size, move(mime_type)));
}

Messages::ImageDecoderServer::DecodeFirstFrameSynchronouslyResponse ConnectionFromClient::decode_first_frame_synchronously(IPC::BufferCopiedOnReceipt encoded_data, Optional<Gfx::IntSize> ideal_size, Optional<ByteString> mime_type)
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

    auto frame_or_error = decoder->frame(0, ideal_size);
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

void ConnectionFromClient::request_animation_frames(i64 session_id, u32 start_frame_index, u32 count)
{
    auto it = m_group->animation_sessions.find(session_id);
    if (it == m_group->animation_sessions.end())
        return;

    auto session = it->value;
    u32 const frame_count = session->frame_count;

    if (start_frame_index >= frame_count)
        return;

    u32 const end_index = min(frame_count, start_frame_index + min(count, frame_count - start_frame_index));

    if (auto previous_job = m_pending_frame_jobs.take(session_id); previous_job.has_value())
        previous_job.value()->cancel();

    m_pending_frame_jobs.set(session_id, start_frame_decode_job(session_id, move(session), start_frame_index, end_index));
}

NonnullRefPtr<ConnectionFromClient::PendingJob> ConnectionFromClient::start_frame_decode_job(i64 session_id, NonnullRefPtr<AnimationSession> session, u32 start_frame_index, u32 end_index)
{
    auto job = make_ref_counted<PendingJob>();
    auto& main_thread_event_loop = Core::EventLoop::current();
    Threading::ThreadPool::the().submit(
        [strong_this = NonnullRefPtr(*this), job, session = move(session), &main_thread_event_loop, session_id, start_frame_index, end_index]() mutable {
            auto result = [&]() -> ErrorOr<FrameDecodeResult> {
                if (job->is_canceled())
                    return FrameDecodeResult {};

                MutexLocker locker { session->decoder_mutex };
                if (!session->decoder)
                    return Error::from_string_literal("Animation session has no decoder");

                Vector<Gfx::ImageFrameDescriptor> frames;
                frames.ensure_capacity(end_index - start_frame_index);
                for (u32 i = start_frame_index; i < end_index; ++i) {
                    if (job->is_canceled())
                        return FrameDecodeResult {};

                    auto frame_or_error = session->decoder->frame(i);
                    if (frame_or_error.is_error()) {
                        if (frames.is_empty())
                            return frame_or_error.release_error();
                        break;
                    }
                    auto frame = frame_or_error.release_value();
                    frame.image->set_alpha_type_destructive(Gfx::AlphaType::Premultiplied);
                    frames.unchecked_append(move(frame));
                }
                return frames;
            }();

            main_thread_event_loop.deferred_invoke([strong_this = move(strong_this), job = move(job), session_id, result = move(result)] mutable {
                auto current_job = strong_this->m_pending_frame_jobs.get(session_id);
                if (!current_job.has_value() || current_job.value() != job.ptr())
                    return;

                if (job->is_canceled()) {
                    strong_this->m_pending_frame_jobs.remove(session_id);
                    return;
                }

                if (result.is_error()) {
                    if (strong_this->is_open())
                        strong_this->async_did_fail_animation_decode(session_id, MUST(String::formatted("Frame decode failed: {}", result.release_error())));
                    strong_this->m_pending_frame_jobs.remove(session_id);
                    return;
                }

                auto frames = result.release_value();
                Vector<RefPtr<Gfx::Bitmap>> bitmaps;
                bitmaps.ensure_capacity(frames.size());
                for (auto& frame : frames)
                    bitmaps.unchecked_append(move(frame.image));
                strong_this->async_did_decode_animation_frames(session_id, Gfx::BitmapSequence { move(bitmaps) });
                strong_this->m_pending_frame_jobs.remove(session_id);
            });
        });

    return job;
}

void ConnectionFromClient::stop_animation_decode(i64 session_id)
{
    // NB: The job belongs to whichever of the clients sharing the session asked for the frames.
    for (auto* client : m_group->clients) {
        if (auto job = client->m_pending_frame_jobs.take(session_id); job.has_value())
            job.value()->cancel();
    }
    m_group->animation_sessions.remove(session_id);
}

void ConnectionFromClient::connect_frame_client(IPC::TransportHandle handle)
{
    auto transport_or_error = handle.create_transport();
    if (transport_or_error.is_error()) {
        dbgln("ImageDecoder: Could not take up a frame client: {}", transport_or_error.error());
        return;
    }
    // NB: The new connection keeps itself alive in s_connections until it dies.
    (void)ConnectionFromClient::construct(transport_or_error.release_value(), m_group);
}

}
