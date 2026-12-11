/*
 * Copyright (c) 2022-2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/FixedArray.h>
#include <AK/Optional.h>
#include <AK/Time.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibMediaCodecs/FrameFlags.h>
#include <LibMediaCodecs/VideoBitstreamMetadata.h>

namespace Media {

class CodedFrame final {
public:
    CodedFrame(CodecID codec_id, AK::Duration presentation_timestamp, AK::Duration decode_timestamp, AK::Duration duration, FrameFlags flags, FixedArray<u8>&& data, Optional<FixedArray<u8>> new_codec_configuration = {})
        : m_codec_id(codec_id)
        , m_flags(flags)
        , m_has_new_codec_configuration(new_codec_configuration.has_value())
        , m_presentation_timestamp(presentation_timestamp)
        , m_decode_timestamp(decode_timestamp)
        , m_duration(duration)
        , m_data(move(data))
        , m_new_codec_configuration(new_codec_configuration.has_value() ? new_codec_configuration.release_value() : FixedArray<u8> {})
        , m_alpha_data()
    {
    }

    ~CodedFrame()
    {
        if (!m_borrows_data)
            m_alpha_data.~FixedArray();
    }

    // Data that a frame reads without owning it.
    struct BorrowedData {
        ReadonlyBytes data;
        Optional<ReadonlyBytes> new_codec_configuration;
        // Empty for a frame that has none.
        ReadonlyBytes alpha_data;
    };

    // Makes a frame that reads its data from the caller's, both of which must outlive it. A copy of the frame owns
    // a copy of the data.
    static CodedFrame borrowing(CodecID codec_id, AK::Duration presentation_timestamp, AK::Duration decode_timestamp, AK::Duration duration, FrameFlags flags, BorrowedData const& borrowed_data LIFETIME_BOUND)
    {
        CodedFrame frame { codec_id, presentation_timestamp, decode_timestamp, duration, flags, FixedArray<u8> {} };
        frame.m_has_new_codec_configuration = borrowed_data.new_codec_configuration.has_value();
        frame.m_alpha_data.~FixedArray();
        frame.m_borrowed_data = &borrowed_data;
        frame.m_borrows_data = true;
        return frame;
    }

    CodedFrame(CodedFrame const& other)
        : CodedFrame(other.m_codec_id, other.m_presentation_timestamp, other.m_decode_timestamp, other.m_duration, other.m_flags, MUST(FixedArray<u8>::create(other.data())), other.new_codec_configuration_storage())
    {
        m_leading_discard = other.m_leading_discard;
        m_trailing_discard = other.m_trailing_discard;
        m_maximum_scene_luminance = other.m_maximum_scene_luminance;
        m_bitstream_metadata = other.m_bitstream_metadata;
        if (auto alpha_data = other.alpha_data(); alpha_data.has_value())
            m_alpha_data = MUST(FixedArray<u8>::create(alpha_data.value()));
    }

    CodedFrame(CodedFrame&& other)
        : m_codec_id(other.m_codec_id)
        , m_flags(other.m_flags)
        , m_has_new_codec_configuration(other.m_has_new_codec_configuration)
        , m_borrows_data(other.m_borrows_data)
        , m_maximum_scene_luminance(other.m_maximum_scene_luminance)
        , m_presentation_timestamp(other.m_presentation_timestamp)
        , m_decode_timestamp(other.m_decode_timestamp)
        , m_duration(other.m_duration)
        , m_leading_discard(other.m_leading_discard)
        , m_trailing_discard(other.m_trailing_discard)
        , m_bitstream_metadata(other.m_bitstream_metadata)
        , m_data(move(other.m_data))
        , m_new_codec_configuration(move(other.m_new_codec_configuration))
    {
        if (m_borrows_data)
            m_borrowed_data = other.m_borrowed_data;
        else
            new (&m_alpha_data) FixedArray<u8>(move(other.m_alpha_data));
    }

    // The copy has no alpha data.
    CodedFrame with_data(FixedArray<u8> data, Optional<FixedArray<u8>> new_codec_configuration) const
    {
        CodedFrame frame { m_codec_id, m_presentation_timestamp, m_decode_timestamp, m_duration, m_flags, move(data), move(new_codec_configuration) };
        frame.m_leading_discard = m_leading_discard;
        frame.m_trailing_discard = m_trailing_discard;
        frame.m_maximum_scene_luminance = m_maximum_scene_luminance;
        frame.m_bitstream_metadata = m_bitstream_metadata;
        return frame;
    }

    CodedFrame& operator=(CodedFrame const& other)
    {
        if (this != &other)
            *this = CodedFrame(other);
        return *this;
    }

    CodedFrame& operator=(CodedFrame&& other)
    {
        if (this != &other) {
            this->~CodedFrame();
            new (this) CodedFrame(move(other));
        }
        return *this;
    }

    CodecID codec_id() const { return m_codec_id; }
    AK::Duration presentation_timestamp() const { return m_presentation_timestamp; }
    void set_presentation_timestamp(AK::Duration timestamp) { m_presentation_timestamp = timestamp; }
    AK::Duration decode_timestamp() const { return m_decode_timestamp; }
    void set_decode_timestamp(AK::Duration timestamp) { m_decode_timestamp = timestamp; }
    AK::Duration duration() const { return m_duration; }
    void set_duration(AK::Duration duration) { m_duration = duration; }

    // Decoded output that is not presented, before the presentation timestamp and after the end of the duration.
    AK::Duration leading_discard() const { return m_leading_discard; }
    void set_leading_discard(AK::Duration discard) { m_leading_discard = discard; }
    AK::Duration trailing_discard() const { return m_trailing_discard; }
    void set_trailing_discard(AK::Duration discard) { m_trailing_discard = discard; }
    AK::Duration decoded_start_timestamp() const { return m_presentation_timestamp - m_leading_discard; }
    FrameFlags flags() const { return m_flags; }
    // The brightest light in the frame's scene in cd/m², where the container carries it apart from the bitstream.
    Optional<float> maximum_scene_luminance() const
    {
        if (m_maximum_scene_luminance > 0)
            return m_maximum_scene_luminance;
        return {};
    }
    void set_maximum_scene_luminance(Optional<float> luminance) { m_maximum_scene_luminance = luminance.value_or(0); }
    // Read from the bitstream by whoever hands the frame to a video decoder, which takes it from here.
    VideoBitstreamMetadata const& bitstream_metadata() const { return m_bitstream_metadata; }
    void set_bitstream_metadata(VideoBitstreamMetadata const& metadata) { m_bitstream_metadata = metadata; }
    // The alpha of the frame's picture, coded as a separate frame that the container carries beside this one.
    Optional<ReadonlyBytes> alpha_data() const LIFETIME_BOUND
    {
        ReadonlyBytes alpha_data;
        if (m_borrows_data)
            alpha_data = m_borrowed_data->alpha_data;
        else
            alpha_data = m_alpha_data.span();
        if (alpha_data.is_empty())
            return {};
        return alpha_data;
    }
    void set_alpha_data(FixedArray<u8> alpha_data)
    {
        VERIFY(!m_borrows_data);
        m_alpha_data = move(alpha_data);
    }
    bool is_keyframe() const { return has_flag(m_flags, FrameFlags::Keyframe); }
    ReadonlyBytes data() const LIFETIME_BOUND
    {
        if (m_borrows_data)
            return m_borrowed_data->data;
        return m_data.span();
    }
    Optional<ReadonlyBytes> new_codec_configuration() const LIFETIME_BOUND
    {
        if (!m_has_new_codec_configuration)
            return {};
        if (m_borrows_data)
            return m_borrowed_data->new_codec_configuration;
        return m_new_codec_configuration.span();
    }

    void set_new_codec_configuration(FixedArray<u8> new_codec_configuration)
    {
        VERIFY(!m_borrows_data);
        m_new_codec_configuration = move(new_codec_configuration);
        m_has_new_codec_configuration = true;
    }

private:
    Optional<FixedArray<u8>> new_codec_configuration_storage() const
    {
        auto configuration = new_codec_configuration();
        if (!configuration.has_value())
            return {};
        return MUST(FixedArray<u8>::create(configuration.value()));
    }

    CodecID m_codec_id;
    FrameFlags m_flags;
    bool m_has_new_codec_configuration { false };
    bool m_borrows_data { false };
    // Stored here to fit in padding.
    float m_maximum_scene_luminance { 0 };
    AK::Duration m_presentation_timestamp;
    AK::Duration m_decode_timestamp;
    AK::Duration m_duration;
    AK::Duration m_leading_discard;
    AK::Duration m_trailing_discard;
    VideoBitstreamMetadata m_bitstream_metadata;
    FixedArray<u8> m_data;
    FixedArray<u8> m_new_codec_configuration;
    // A frame that borrows its data has no storage of its own to keep any in, so what it borrows takes the place of
    // the last of it, which keeps the frame at the size that buffered frames are accounted as.
    union {
        FixedArray<u8> m_alpha_data;
        BorrowedData const* m_borrowed_data;
    };
};

}
