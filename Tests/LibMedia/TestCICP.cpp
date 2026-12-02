/*
 * Copyright (c) 2026, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMediaCodecs/Color/CodingIndependentCodePoints.h>
#include <LibMediaCodecs/Color/ColorMetadata.h>
#include <LibMediaCodecs/Subsampling.h>
#include <LibTest/TestCase.h>

TEST_CASE(adopt_specified_values_ignores_reserved_and_unspecified_values)
{
    Media::CodingIndependentCodePoints cicp {
        Media::ColorPrimaries::BT709, Media::TransferCharacteristics::BT709,
        Media::MatrixCoefficients::BT709, Media::VideoFullRangeFlag::Studio
    };

    cicp.adopt_specified_values({ static_cast<Media::ColorPrimaries>(0), static_cast<Media::TransferCharacteristics>(0),
        Media::MatrixCoefficients::Unspecified, Media::VideoFullRangeFlag::Unspecified });

    EXPECT_EQ(cicp.color_primaries(), Media::ColorPrimaries::BT709);
    EXPECT_EQ(cicp.transfer_characteristics(), Media::TransferCharacteristics::BT709);
    EXPECT_EQ(cicp.matrix_coefficients(), Media::MatrixCoefficients::BT709);
    EXPECT_EQ(cicp.video_full_range_flag(), Media::VideoFullRangeFlag::Studio);
}

TEST_CASE(adopt_specified_values_adopts_valid_values)
{
    Media::CodingIndependentCodePoints cicp {
        Media::ColorPrimaries::Unspecified, Media::TransferCharacteristics::Unspecified,
        Media::MatrixCoefficients::Unspecified, Media::VideoFullRangeFlag::Unspecified
    };

    cicp.adopt_specified_values({ Media::ColorPrimaries::BT2020, Media::TransferCharacteristics::SRGB,
        Media::MatrixCoefficients::BT601, Media::VideoFullRangeFlag::Full });

    EXPECT_EQ(cicp.color_primaries(), Media::ColorPrimaries::BT2020);
    EXPECT_EQ(cicp.transfer_characteristics(), Media::TransferCharacteristics::SRGB);
    EXPECT_EQ(cicp.matrix_coefficients(), Media::MatrixCoefficients::BT601);
    EXPECT_EQ(cicp.video_full_range_flag(), Media::VideoFullRangeFlag::Full);
}

TEST_CASE(adopting_content_light_levels_keeps_known_levels_over_unknown_ones)
{
    Media::ColorMetadata metadata;
    metadata.content_light_level_information = Media::ContentLightLevelInformation { .maximum_content_light_level = 1000, .maximum_frame_average_light_level = 400 };

    Media::ColorMetadata unknown_peak;
    unknown_peak.content_light_level_information = Media::ContentLightLevelInformation { .maximum_content_light_level = 0, .maximum_frame_average_light_level = 300 };
    metadata.adopt_specified_values(unknown_peak);
    EXPECT_EQ(metadata.content_light_level_information->maximum_content_light_level, 1000);
    EXPECT_EQ(metadata.content_light_level_information->maximum_frame_average_light_level, 300);

    Media::ColorMetadata unknown_levels;
    unknown_levels.content_light_level_information = Media::ContentLightLevelInformation {};
    metadata.adopt_specified_values(unknown_levels);
    EXPECT_EQ(metadata.content_light_level_information->maximum_content_light_level, 1000);
    EXPECT_EQ(metadata.content_light_level_information->maximum_frame_average_light_level, 300);
}

TEST_CASE(subsampling_is_formatted_as_a_ratio)
{
    EXPECT_EQ(ByteString::formatted("{}", Media::Subsampling::yuv420()), "4:2:0"sv);
    EXPECT_EQ(ByteString::formatted("{}", Media::Subsampling::yuv422()), "4:2:2"sv);
    EXPECT_EQ(ByteString::formatted("{}", Media::Subsampling::yuv444()), "4:4:4"sv);
    EXPECT_EQ(ByteString::formatted("{}", Media::Subsampling(false, true)), "4:4:0"sv);
}

TEST_CASE(high_dynamic_range_metadata_is_formatted_in_its_units)
{
    Media::MasteringDisplayColorVolume volume {
        .red = { 0.708f, 0.292f },
        .green = { 0.17f, 0.797f },
        .blue = { 0.131f, 0.046f },
        .white_point = { 0.3127f, 0.329f },
        .maximum_luminance = 1000,
        .minimum_luminance = 0.0001f,
    };
    EXPECT_EQ(ByteString::formatted("{}", volume), "R (0.708, 0.292) G (0.17, 0.797) B (0.131, 0.046) WP (0.3127, 0.329), 0.0001-1000 cd/m²"sv);

    EXPECT_EQ(ByteString::formatted("{}", Media::ContentLightLevelInformation { 1000, 400 }), "MaxCLL 1000 cd/m², MaxFALL 400 cd/m²"sv);
    EXPECT_EQ(ByteString::formatted("{}", Media::ContentLightLevelInformation { 0, 400 }), "MaxCLL unknown, MaxFALL 400 cd/m²"sv);
}

TEST_CASE(code_points_are_formatted_by_their_common_names)
{
    EXPECT_EQ(ByteString::formatted("{}", Media::TransferCharacteristics::SMPTE2084), "PQ"sv);
    EXPECT_EQ(ByteString::formatted("{}", Media::TransferCharacteristics::HLG), "HLG"sv);
    EXPECT_EQ(ByteString::formatted("{}", Media::MatrixCoefficients::BT2020NonConstantLuminance), "BT.2020 (NCL)"sv);
    EXPECT_EQ(ByteString::formatted("{}", Media::ColorPrimaries::BT470BG), "BT.470 B/G"sv);
    EXPECT_EQ(ByteString::formatted("{}", Media::ColorPrimaries::SMPTE432), "Display P3"sv);
}
