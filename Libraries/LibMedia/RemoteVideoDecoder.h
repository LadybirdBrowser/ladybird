/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/kmalloc.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibIPC/Forward.h>
#include <LibMedia/Export.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibMediaCodecs/CodecParameters.h>
#include <LibMediaCodecs/DecoderCapabilities.h>
#include <LibMediaCodecs/VideoDecoder.h>
#include <LibMediaCodecs/VideoDecoderRegistry.h>

namespace Media {

// Decodes in the VideoDecoderServer, with the first of the server's decoders that can decode the codec, starting at a
// given index. Creating the decoder waits for the server to have created its own. Coded frames are written to a
// shared-memory ring and submitted without waiting,
// and the server answers each one once it has consumed it. Output is waited for once the current generation's frames
// the server has yet to answer reach the maximum in flight, unless the server waits for one of its slots to be
// released here, which is answered with TryAgain.
//
// If the server is lost, or makes no progress for too long while it is waited on, the next call reports
// NeedsResubmission, and the coded frames submitted after it, starting from a keyframe, go to a new server. A decoder
// that cannot get a new server, which whoever launches them decides, answers NotImplemented instead, so that its stream
// falls back to the next decoder. A server found stuck is reported, so that whoever launched it can end it.
class MEDIA_API RemoteVideoDecoder final : public VideoDecoder {
public:
    AK_ALLOC_WITH_KMALLOC;

    static constexpr size_t MAXIMUM_FRAMES_IN_FLIGHT = 2;

    // The requester is called on the event loop of the thread installing it, and answers through the callback on that
    // thread, at once or later. Decoders are created and asked for capabilities on other threads, which wait for the
    // answer; the installing thread never asks, since it could not return to its event loop while waiting.
    using TransportCallback = Function<void(ErrorOr<NonnullOwnPtr<IPC::Transport>>)>;
    using TransportRequester = Function<void(TransportCallback)>;
    // Called on the same event loop as the requester, so the report comes before the request for a replacement.
    using UnresponsiveServerReporter = Function<void()>;
    static void set_server_broker(TransportRequester, UnresponsiveServerReporter);
    static void set_time_without_progress_until_server_is_stuck(AK::Duration);

    static Optional<DecoderCapabilities> capabilities(ParsedCodec const&);
    // Returns the decoder along with the index of the server's decoder it decodes with.
    static DecoderErrorOr<VideoDecoderInSet> try_create(ParsedCodec const&, ReadonlyBytes codec_initialization_data, u32 first_hosted_decoder_index = 0, DecoderSearch = DecoderSearch::FromIndexOnward);

    virtual ~RemoteVideoDecoder() override;

    virtual void set_storage_freed_callback(Function<void()>) override;
    virtual void set_decode_completed_callback(Function<void(DecodeCompletion)>) override;
    virtual bool has_any_decode_in_progress() const override;

    virtual DecoderErrorOr<void> receive_coded_data(CodedFrame const&, DecodeIntent) override;
    virtual void signal_end_of_stream() override;
    virtual DecoderErrorOr<NonnullRefPtr<VideoFrame>> take_next_output(ColorMetadata const& container_color_metadata, Optional<AK::Duration> target = {}) override;
    virtual void flush() override;
    // The name of the server's decoder, as of the latest output taken.
    virtual String name() const override { return m_name; }

    struct State;

private:
    RemoteVideoDecoder(ParsedCodec, ByteBuffer codec_configuration, u32 first_hosted_decoder_index, DecoderSearch, NonnullRefPtr<State>);

    DecoderErrorOr<void> start_server_decoder();
    DecoderErrorOr<void> request_server_decoder();
    // Returns false if the server was lost before it answered.
    DecoderErrorOr<bool> wait_for_server_decoder_creation();
    DecoderErrorOr<u64> write_to_ring(ReadonlyBytes);
    DecoderError report_server_loss();

    ParsedCodec const m_codec;
    ByteBuffer m_codec_configuration;
    // The decoder to start from on the server, which, once the server has created one, is the one it created, so that
    // a replacement server creates the same one again.
    u32 m_hosted_decoder_index { 0 };
    DecoderSearch m_decoder_search { DecoderSearch::FromIndexOnward };
    String m_name;
    NonnullRefPtr<State> m_state;

    // Only the caller's thread uses these.
    bool m_reached_end_of_stream { false };
    bool m_server_loss_was_reported { false };
    Optional<AK::Duration> m_output_target;
    Core::AnonymousBuffer m_ring;
    u64 m_ring_serial { 0 };
    u64 m_ring_write_offset { 0 };
};

}
