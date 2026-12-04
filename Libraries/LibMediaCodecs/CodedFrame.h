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
    {
    }

    CodedFrame(CodedFrame const& other)
        : CodedFrame(other.m_codec_id, other.m_presentation_timestamp, other.m_decode_timestamp, other.m_duration, other.m_flags, MUST(other.m_data.clone()), other.new_codec_configuration_storage())
    {
        m_leading_discard = other.m_leading_discard;
        m_trailing_discard = other.m_trailing_discard;
        m_maximum_scene_luminance = other.m_maximum_scene_luminance;
        if (!other.m_alpha_data.is_empty())
            m_alpha_data = MUST(other.m_alpha_data.clone());
    }

    CodedFrame(CodedFrame&&) = default;

    // The copy has no alpha data.
    CodedFrame with_data(FixedArray<u8> data, Optional<FixedArray<u8>> new_codec_configuration) const
    {
        CodedFrame frame { m_codec_id, m_presentation_timestamp, m_decode_timestamp, m_duration, m_flags, move(data), move(new_codec_configuration) };
        frame.m_leading_discard = m_leading_discard;
        frame.m_trailing_discard = m_trailing_discard;
        frame.m_maximum_scene_luminance = m_maximum_scene_luminance;
        return frame;
    }

    CodedFrame& operator=(CodedFrame const& other)
    {
        if (this != &other)
            *this = CodedFrame(other);
        return *this;
    }

    CodedFrame& operator=(CodedFrame&&) = default;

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
    // The alpha of the frame's picture, coded as a separate frame that the container carries beside this one.
    Optional<ReadonlyBytes> alpha_data() const LIFETIME_BOUND
    {
        if (m_alpha_data.is_empty())
            return {};
        return m_alpha_data.span();
    }
    void set_alpha_data(FixedArray<u8> alpha_data) { m_alpha_data = move(alpha_data); }
    bool is_keyframe() const { return has_flag(m_flags, FrameFlags::Keyframe); }
    ReadonlyBytes data() const LIFETIME_BOUND { return m_data.span(); }
    Optional<ReadonlyBytes> new_codec_configuration() const LIFETIME_BOUND
    {
        if (!m_has_new_codec_configuration)
            return {};
        return m_new_codec_configuration.span();
    }

    void set_new_codec_configuration(FixedArray<u8> new_codec_configuration)
    {
        m_new_codec_configuration = move(new_codec_configuration);
        m_has_new_codec_configuration = true;
    }

private:
    Optional<FixedArray<u8>> new_codec_configuration_storage() const
    {
        if (!m_has_new_codec_configuration)
            return {};
        return MUST(m_new_codec_configuration.clone());
    }

    CodecID m_codec_id;
    FrameFlags m_flags;
    bool m_has_new_codec_configuration { false };
    // Stored here to fit in padding.
    float m_maximum_scene_luminance { 0 };
    AK::Duration m_presentation_timestamp;
    AK::Duration m_decode_timestamp;
    AK::Duration m_duration;
    AK::Duration m_leading_discard;
    AK::Duration m_trailing_discard;
    FixedArray<u8> m_data;
    FixedArray<u8> m_new_codec_configuration;
    FixedArray<u8> m_alpha_data;
};

}
