/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Endian.h>
#include <AK/FixedArray.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/Types.h>

namespace Media::Codecs {

// How the NAL units of an H.264 or H.265 frame are delimited. A container prefixes each with its length, and the byte
// stream format of Annex B puts a start code before each.
enum class NALUnitFraming : u8 {
    LengthPrefixed,
    AnnexB,
};

// H.264 and H.265 configuration records both prefix their stored parameter sets with a 16-bit length.
constexpr u8 CONFIGURATION_RECORD_NAL_UNIT_LENGTH_SIZE = 2;

// Walk length-prefixed NAL units without retaining their backing storage or allocating a collection.
class NALUnitIterator {
public:
    NALUnitIterator(ReadonlyBytes data, u8 length_size)
        : m_remaining_data(data)
        , m_length_size(length_size)
        , m_has_error(length_size < 1 || length_size > 4)
    {
    }

    Optional<ReadonlyBytes> next()
    {
        if (m_has_error || m_remaining_data.is_empty())
            return {};
        if (m_remaining_data.size() < m_length_size) {
            m_has_error = true;
            return {};
        }
        u32 length = 0;
        for (u8 index = 0; index < m_length_size; ++index)
            length = (length << 8) | m_remaining_data[index];
        m_remaining_data = m_remaining_data.slice(m_length_size);
        if (length == 0 || length > m_remaining_data.size()) {
            m_has_error = true;
            return {};
        }
        auto nal_unit = m_remaining_data.trim(length);
        m_remaining_data = m_remaining_data.slice(length);
        return nal_unit;
    }

    bool has_error() const { return m_has_error; }

    // Empty once a walk has failed, so that a caller cannot resume from an offset the walk never reached.
    ReadonlyBytes remaining_data() const { return m_has_error ? ReadonlyBytes {} : m_remaining_data; }

private:
    ReadonlyBytes m_remaining_data;
    u8 m_length_size;
    bool m_has_error;
};

// Walk the NAL units of a byte stream in the format of ITU-T H.264 and H.265 Annex B, where each follows a start code.
class AnnexBNALUnitIterator {
public:
    explicit AnnexBNALUnitIterator(ReadonlyBytes data)
        : m_remaining_data(data)
    {
    }

    Optional<ReadonlyBytes> next()
    {
        // H.264 (08/2024), B.2: Each NAL unit follows the three bytes 0x000001, and ends where the next three bytes
        // are 0x000000 or 0x000001. Anything else between NAL units is zero bytes.
        while (true) {
            auto start = find_zero_zero_then(m_remaining_data, StartCodeOnly::Yes);
            if (!start.has_value()) {
                m_remaining_data = {};
                return {};
            }
            auto data = m_remaining_data.slice(start.value() + 3);
            auto end = find_zero_zero_then(data, StartCodeOnly::No).value_or(data.size());
            m_remaining_data = data.slice(end);
            if (end > 0)
                return data.trim(end);
        }
    }

private:
    enum class StartCodeOnly : u8 {
        No,
        Yes,
    };

    // The position of the first 0x000001, or with StartCodeOnly::No, of the first 0x000000 or 0x000001.
    static Optional<size_t> find_zero_zero_then(ReadonlyBytes data, StartCodeOnly start_code_only)
    {
        for (size_t index = 0; index + 3 <= data.size(); index++) {
            if (data[index] != 0 || data[index + 1] != 0)
                continue;
            if (data[index + 2] == 1 || (data[index + 2] == 0 && start_code_only == StartCodeOnly::No))
                return index;
        }
        return {};
    }

    ReadonlyBytes m_remaining_data;
};

// The frame's NAL units, each following a four-byte length in place of a start code.
inline FixedArray<u8> length_prefixed_frame_from_annex_b(ReadonlyBytes annex_b_frame)
{
    static constexpr size_t nal_unit_length_size = 4;
    ByteBuffer frame;
    frame.ensure_capacity(annex_b_frame.size() + nal_unit_length_size);
    AnnexBNALUnitIterator iterator { annex_b_frame };
    for (auto nal_unit = iterator.next(); nal_unit.has_value(); nal_unit = iterator.next()) {
        BigEndian<u32> size = static_cast<u32>(nal_unit.value().size());
        frame.append(&size, sizeof(size));
        frame.append(nal_unit.value());
    }
    return MUST(FixedArray<u8>::create(frame.span()));
}

}
