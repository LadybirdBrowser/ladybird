/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <AK/ByteBuffer.h>
#include <AK/Error.h>
#include <AK/FixedArray.h>
#include <AK/GenericLexer.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/Vector.h>
#include <LibGfx/Color.h>
#include <LibMediaCodecs/CodedFrame.h>
#include <LibMediaCodecs/Color/ColorMetadata.h>
#include <LibMediaCodecs/Export.h>

namespace Media::Codecs {

class H265 {
public:
    // https://mp4ra.org/registered-types/object-types
    static constexpr u8 OBJECT_TYPE_INDICATION = 0x23;

    // ITU-T H.265 (07/2024), Annex A, limited to the profiles a representative record was captured for. The range
    // extensions profiles share one profile_idc and are told apart by the bit depth and chroma format they allow.
    enum class Profile : u8 {
        Main,
        Main10,
        Main12,
        Main422_10,
        Main422_12,
        Main444,
        Main444_10,
        Main444_12,
    };

    struct Parameters {
        Array<u8, 6> constraint_indicator_flags;
        u32 profile_compatibility_flags { 0 };
        u8 profile_space { 0 };
        u8 profile_idc { 0 };
        u8 level_idc { 0 };
        bool tier_flag { false };

        // The most constrained profile the stream states conformance to, which is the one a decoder need only
        // support to decode it. Empty for profiles no record was captured for.
        MEDIACODECS_API Optional<Profile> profile() const;

        bool operator==(Parameters const&) const = default;
    };

    static Optional<Parameters> parse_codec_parameters(GenericLexer&);
    static MEDIACODECS_API Optional<Parameters> parse_configuration_record(ReadonlyBytes);

    // The parameter sets a decoder is configured from. They are views into the configuration record they were read
    // from, so they live only as long as it does. Any of the collections may be empty.
    struct ParameterSets {
        Vector<ReadonlyBytes, 2> video;
        Vector<ReadonlyBytes, 2> sequence;
        Vector<ReadonlyBytes, 2> picture;
        // Sequence and picture parameter sets with a nonzero nuh_layer_id.
        Vector<ReadonlyBytes, 2> enhancement_layer;
        Vector<ReadonlyBytes, 1> supplemental_enhancement_information;
        u8 nal_unit_length_size { 4 };
    };

    struct NALUnitHeader {
        u8 nal_unit_type;
        u8 nuh_layer_id;
        u8 temporal_id;
    };

    struct VideoParameterSet {
        u8 vps_video_parameter_set_id;
    };

    struct SequenceParameterSet {
        Parameters parameters;
        u8 sps_seq_parameter_set_id;
        u8 sps_video_parameter_set_id;
        u8 sps_max_sub_layers_minus1;
        bool sps_temporal_id_nesting_flag;
        u8 sps_max_num_reorder_pics;
        u8 chroma_format_idc;
        u8 bit_depth_luma;
        u8 bit_depth_chroma;
        u32 pic_width_in_luma_samples;
        u32 pic_height_in_luma_samples;
        // The size within the conformance window, or zero when the window is out of range.
        u32 width;
        u32 height;
        CodingIndependentCodePoints cicp;
    };

    struct PictureParameterSet {
        u8 pps_pic_parameter_set_id;
        u8 pps_seq_parameter_set_id;
    };

    // Latest definitions by ID, independently of which parameter sets are active (H.265, 7.4.2.4.1).
    class MEDIACODECS_API ParameterSetStore {
    public:
        struct StoredVPS {
            VideoParameterSet parameters;
            ByteBuffer nal_unit;
        };
        struct StoredSPS {
            SequenceParameterSet parameters;
            ByteBuffer nal_unit;
        };
        struct StoredPPS {
            PictureParameterSet parameters;
            ByteBuffer nal_unit;
        };
        struct StoredEnhancementLayerSet {
            u8 nal_unit_type;
            u8 nuh_layer_id;
            u8 id;
            ByteBuffer nal_unit;
        };

        ParameterSetStore();

        // Returns true for each set that defines something the store did not already hold. A repeated definition
        // or another NAL type returns false. A failed update preserves the existing definition.
        ErrorOr<bool> apply_nal_unit(ReadonlyBytes);

        // Views and pointers must be reacquired after updates, which can grow the backing vectors.
        Span<StoredVPS const> video_parameter_sets() const { return m_video; }
        Span<StoredSPS const> sequence_parameter_sets() const { return m_sequence; }
        Span<StoredPPS const> picture_parameter_sets() const { return m_picture; }
        // Not included in sequence_parameter_sets() or picture_parameter_sets().
        Span<StoredEnhancementLayerSet const> enhancement_layer_sets() const { return m_enhancement_layer; }
        StoredVPS const* video_parameter_set(u8 id) const;
        StoredSPS const* sequence_parameter_set(u8 id) const;
        StoredPPS const* picture_parameter_set(u8 id) const;

    private:
        static constexpr u16 ABSENT = 0xffff;
        // ITU-T H.265 (07/2024), 7.4.3.1, 7.4.3.2.1 and 7.4.3.3.1: 16 VPS IDs, 16 SPS IDs and 64 PPS IDs.
        Array<u16, 16> m_video_indices;
        Array<u16, 16> m_sequence_indices;
        Array<u16, 64> m_picture_indices;
        Vector<StoredVPS, 2> m_video;
        Vector<StoredSPS, 2> m_sequence;
        Vector<StoredPPS, 2> m_picture;
        Vector<StoredEnhancementLayerSet, 2> m_enhancement_layer;
    };

    // Unlike H.264's single byte, an H.265 NAL unit header is two, so it cannot be read from the first byte alone.
    static MEDIACODECS_API Optional<NALUnitHeader> parse_nal_unit_header(ReadonlyBytes nal_unit);
    static MEDIACODECS_API bool is_coded_slice(NALUnitHeader const&);
    static MEDIACODECS_API bool is_sub_layer_non_reference(NALUnitHeader const&);
    static MEDIACODECS_API bool is_parameter_set(NALUnitHeader const&);
    static MEDIACODECS_API bool is_random_access_point(NALUnitHeader const&);
    static MEDIACODECS_API bool is_random_access_skipped_leading(NALUnitHeader const&);
    static MEDIACODECS_API bool has_random_access_skipped_leading_pictures(NALUnitHeader const&);
    // IDR and BLA pictures always start a coded video sequence. A CRA picture only starts one at the start of the
    // bitstream or after an end of sequence, which its header cannot tell.
    static MEDIACODECS_API bool begins_coded_video_sequence(NALUnitHeader const&);
    // The picture after an end of sequence or end of bitstream NAL unit starts a coded video sequence, whatever its type.
    static MEDIACODECS_API bool ends_coded_video_sequence(NALUnitHeader const&);

    // The HDR metadata a base layer NAL unit carries, if any. The scene peak applies to the picture the NAL unit is part
    // of, and the rest to its coded video sequence.
    static MEDIACODECS_API ColorMetadata high_dynamic_range_metadata_of_nal_unit(ReadonlyBytes nal_unit);
    static MEDIACODECS_API bool video_parameter_set_declares_enhancement_layers(ReadonlyBytes nal_unit);
    // Makes a video parameter set declare the base layer alone. Only vps_max_layers_minus1 changes.
    static MEDIACODECS_API void restrict_video_parameter_set_to_base_layer(Bytes nal_unit);

    class MEDIACODECS_API BaseLayerRestriction {
    public:
        // Empty if no video parameter set needs restricting.
        ErrorOr<Optional<ByteBuffer>> restricted_configuration(ReadonlyBytes configuration_record);
        // Empty if no video parameter set in the frame's data or the configuration it brings needs restricting.
        ErrorOr<Optional<CodedFrame>> restricted_frame(CodedFrame const&);

    private:
        u8 m_nal_unit_length_size { 4 };
    };

    static MEDIACODECS_API Optional<Gfx::AlphaType> alpha_type_of_nal_unit(ReadonlyBytes nal_unit);

    // Parse the fields needed for parameter-set tracking and output reordering from a complete NAL unit,
    // including its header. These do not validate the remaining syntax of the parameter set.
    static MEDIACODECS_API Optional<VideoParameterSet> parse_video_parameter_set(ReadonlyBytes nal_unit);
    static MEDIACODECS_API Optional<SequenceParameterSet> parse_sequence_parameter_set(ReadonlyBytes nal_unit);
    static MEDIACODECS_API Optional<PictureParameterSet> parse_picture_parameter_set(ReadonlyBytes nal_unit);
    // The PPS that a base layer coded slice segment refers to, from its slice segment header.
    static MEDIACODECS_API Optional<u8> picture_parameter_set_id_of_slice(ReadonlyBytes nal_unit);

    static MEDIACODECS_API Optional<ParameterSets> parse_parameter_sets_from_configuration_record(ReadonlyBytes configuration_record);
    // A configuration record holding the stored parameter sets, for frames whose NAL units each follow a four-byte
    // length. There is none until the store holds a PPS along with the SPS and VPS it refers to.
    static MEDIACODECS_API Optional<FixedArray<u8>> configuration_record_from_parameter_sets(ParameterSetStore const&);

    // A configuration record standing in for streams carrying this profile, so that a platform decoder can be asked
    // what it supports before any stream has arrived. Empty for profiles that no record was captured for. The
    // constraint flags are needed because the range extensions profiles all share one profile_idc.
    static MEDIACODECS_API ReadonlyBytes representative_configuration_record_for_profile(Profile);

    // Parameters that resolve to this profile and nothing more, for keying answers that depend only on it.
    static MEDIACODECS_API Parameters canonical_parameters_for_profile(Profile);
};

}
