/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/LinuxDmaBufHandle.h>
#include <LibTest/TestCase.h>
#include <libdrm/drm_fourcc.h>

TEST_CASE(a_linear_format_is_named_by_its_fourcc)
{
    EXPECT_EQ(ByteString::formatted("{}", Gfx::LinuxDmaBufFormat { DRM_FORMAT_NV12, DRM_FORMAT_MOD_LINEAR }), "NV12, linear"sv);
    EXPECT_EQ(ByteString::formatted("{}", Gfx::LinuxDmaBufFormat { DRM_FORMAT_R8, DRM_FORMAT_MOD_LINEAR }), "R8, linear"sv);
}

TEST_CASE(a_vendor_modifier_is_named_by_its_vendor)
{
    EXPECT_EQ(ByteString::formatted("{}", Gfx::LinuxDmaBufFormat { DRM_FORMAT_NV12, 0x0300000000606014 }), "NV12, NVIDIA 0x606014"sv);
    EXPECT_EQ(ByteString::formatted("{}", Gfx::LinuxDmaBufFormat { DRM_FORMAT_P010, DRM_FORMAT_MOD_INVALID }), "P010, invalid modifier"sv);
}

TEST_CASE(an_unknown_vendor_keeps_the_whole_modifier)
{
    EXPECT_EQ(ByteString::formatted("{}", Gfx::LinuxDmaBufFormat { DRM_FORMAT_NV12, 0x7e00000000000001 }), "NV12, 0x7e00000000000001"sv);
}
