/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/HashMap.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/Queue.h>
#include <AK/RefPtr.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <LibMediaCodecs/Export.h>
#include <LibMediaCodecs/VideoDecoder.h>
#include <LibMediaCodecs/VideoFrame.h>

namespace Media {

// Decodes a stream whose alpha is coded as a second stream of pictures, with one decoder for each. The frames of the
// two are matched up by their timestamps.
class MEDIACODECS_API PairedVideoDecoders {
public:
    PairedVideoDecoders(NonnullOwnPtr<VideoDecoder> color_decoder, NonnullOwnPtr<VideoDecoder> alpha_decoder);

    VideoDecoder const& color_decoder() const { return *m_color_decoder; }
    VideoDecoder const& alpha_decoder() const { return *m_alpha_decoder; }

    // These behave as the same functions of a decoder do, for the two decoders together.
    void set_storage_freed_callback(Function<void()>);
    void set_decode_completed_callback(Function<void(DecodeCompletion)>);
    bool has_any_decode_in_progress() const;
    void signal_end_of_stream();
    void flush();

    // A frame submitted without alpha is handed out without an alpha frame.
    DecoderErrorOr<void> receive_coded_data(CodedFrame const& color, Optional<CodedFrame const&> alpha, DecodeIntent);

    struct Output {
        NonnullRefPtr<VideoFrame> color;
        // Null for a frame whose coded data came without alpha, or whose alpha was never decoded.
        RefPtr<VideoFrame> alpha;
    };
    DecoderErrorOr<Output> take_next_output(ColorMetadata const& container_color_metadata, Optional<AK::Duration> target = {});

private:
    template<typename... Arguments>
    struct SharedCallback final : public AtomicRefCounted<SharedCallback<Arguments...>> {
        Function<void(Arguments...)> callback;
    };

    // The end of a decoder's stream, or its need for more input or another try.
    struct StoppedFor {
        DecoderError error;
    };
    // Takes every frame a decoder has ready. Fails with any error other than those that StoppedFor holds.
    static DecoderErrorOr<StoppedFor> take_ready_frames(VideoDecoder&, ColorMetadata const& container_color_metadata, Optional<AK::Duration> target, Function<void(NonnullRefPtr<VideoFrame>)> const& take_frame);
    // Whether the frame that came out with the timestamp was submitted with alpha.
    bool take_record_of_submitted_frame(AK::Duration timestamp);

    NonnullOwnPtr<VideoDecoder> m_color_decoder;
    NonnullOwnPtr<VideoDecoder> m_alpha_decoder;

    struct ColorFrameAwaitingAlpha {
        NonnullRefPtr<VideoFrame> frame;
        bool was_submitted_with_alpha { false };
    };

    // Only the caller's thread uses these.
    Queue<ColorFrameAwaitingAlpha> m_color_frames_awaiting_alpha;
    Queue<NonnullRefPtr<VideoFrame>> m_alpha_frames_awaiting_color;
    // Whether each frame submitted for output that has not come out had alpha, by timestamp. Frames of one timestamp
    // are in the order they were submitted in.
    HashMap<i64, Vector<bool, 1>> m_submitted_frames_had_alpha;
};

}
