/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Span.h>
#include <AK/Time.h>
#include <AK/kmalloc.h>
#include <LibAudio/Forward.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibWeb/Export.h>
#include <LibWeb/MediaClient/DecoderError.h>
#include <LibWeb/MediaClient/RustFFI.h>

namespace MediaClient {

// Decodes audio with the bundled FFmpeg, through the decoder in Rust.
class WEB_API AudioDecoder {
    AK_MAKE_NONCOPYABLE(AudioDecoder);
    AK_MAKE_NONMOVABLE(AudioDecoder);
    AK_ALLOC_WITH_KMALLOC;

public:
    static ErrorOr<NonnullOwnPtr<AudioDecoder>, DecoderError> try_create(Media::CodecID, Audio::SampleSpecification const&, ReadonlyBytes codec_initialization_data);
    ~AudioDecoder();

    // Takes a key frame that is presented and decoded at the timestamp.
    ErrorOr<void, DecoderError> receive_coded_data(AK::Duration timestamp, ReadonlyBytes data);
    // The block must be value-initialized.
    ErrorOr<void, DecoderError> write_next_block(Media::AudioBlock&);

private:
    explicit AudioDecoder(RustFFI::FFmpegAudioDecoder*);

    RustFFI::FFmpegAudioDecoder* m_decoder { nullptr };
};

}
