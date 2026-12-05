/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Assertions.h>
#include <AK/Types.h>
#include <LibMediaCodecs/TrackType.h>

namespace Media {

static constexpr u32 MAXIMUM_DECODER_SET_COUNT = 1u << 8;
static constexpr u32 MAXIMUM_DECODER_COUNT_IN_SET = 1u << 24;

// Identifies a decoder by the set of decoders it was installed in and its index within the set, so that creating
// another one can continue after it. Each kind of track indexes its own registry, so their selections are distinct
// types and cannot be exchanged.
template<TrackType track_type>
class DecoderSelection {
public:
    DecoderSelection() = default;
    DecoderSelection(i32 set_index, u32 decoder_index)
        : m_set_index(set_index)
        , m_decoder_index(decoder_index)
    {
        VERIFY(set_index >= 0);
        VERIFY(static_cast<u32>(set_index) < MAXIMUM_DECODER_SET_COUNT);
    }

    bool has_value() const { return m_set_index >= 0; }
    i32 set_index() const { return m_set_index; }
    u32 decoder_index() const { return m_decoder_index; }

    bool operator==(DecoderSelection const&) const = default;

private:
    i32 m_set_index { -1 };
    u32 m_decoder_index { 0 };
};

using AudioDecoderSelection = DecoderSelection<TrackType::Audio>;
using VideoDecoderSelection = DecoderSelection<TrackType::Video>;

}
