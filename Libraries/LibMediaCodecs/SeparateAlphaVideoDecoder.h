/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/FixedArray.h>
#include <LibMediaCodecs/Export.h>
#include <LibMediaCodecs/PairedVideoDecoders.h>
#include <LibMediaCodecs/VideoDecoder.h>

namespace Media {

// Decodes a stream whose frames carry the alpha of their pictures as CodedFrame::alpha_data(), with a second decoder
// for the alpha.
class MEDIACODECS_API SeparateAlphaVideoDecoder final : public VideoDecoder {
public:
    AK_ALLOC_WITH_KMALLOC;

    SeparateAlphaVideoDecoder(NonnullOwnPtr<VideoDecoder> color_decoder, NonnullOwnPtr<VideoDecoder> alpha_decoder);

    virtual void set_storage_freed_callback(Function<void()> callback) override { m_decoders.set_storage_freed_callback(move(callback)); }
    virtual void set_decode_completed_callback(Function<void(DecodeCompletion)> callback) override { m_decoders.set_decode_completed_callback(move(callback)); }
    virtual bool has_any_decode_in_progress() const override { return m_decoders.has_any_decode_in_progress(); }

    virtual DecoderErrorOr<void> receive_coded_data(CodedFrame const&, DecodeIntent) override;
    virtual void signal_end_of_stream() override { m_decoders.signal_end_of_stream(); }
    virtual DecoderErrorOr<NonnullRefPtr<VideoFrame>> take_next_output(ColorMetadata const& container_color_metadata, Optional<AK::Duration> target = {}) override;
    virtual void flush() override { m_decoders.flush(); }

    virtual String name() const override;

private:
    PairedVideoDecoders m_decoders;
    Optional<FixedArray<u8>> m_configuration_awaiting_alpha;
};

}
