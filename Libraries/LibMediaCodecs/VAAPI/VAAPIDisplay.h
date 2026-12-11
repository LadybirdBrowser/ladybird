/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#ifdef USE_VAAPI

#    include <AK/Error.h>
#    include <AK/NonnullOwnPtr.h>
#    include <AK/String.h>
#    include <AK/Vector.h>
#    include <LibGfx/DrmRenderNode.h>
#    include <LibGfx/LinuxDmaBufHandle.h>
#    include <LibMediaCodecs/CodecID.h>
#    include <LibMediaCodecs/CodecParameters.h>
#    include <LibMediaCodecs/Export.h>

extern "C" {
enum class LadybirdMediaVAAPIProfile : u8;
}

namespace Media {

struct LibVAFunctions;

// A VA-API display on one GPU's render node, with its driver loaded. A process creates its own before it is sandboxed,
// since loading the driver reads files that the sandbox does not allow.
class MEDIACODECS_API VAAPIDisplay {
public:
    AK_ALLOC_WITH_KMALLOC;

    static ErrorOr<NonnullOwnPtr<VAAPIDisplay>> create(Gfx::DrmRenderNode);
    static ErrorOr<void> create_for_process(Gfx::DrmRenderNode);
    // Null unless the process has created its display.
    static VAAPIDisplay* the();

    ~VAAPIDisplay();

    // The VADisplay, which callers without libva's headers hold as what it is, a pointer.
    void* display() const { return m_display; }
    String const& vendor() const { return m_vendor; }

    // Whether the driver decodes the codec's most common profile into 4:2:0 surfaces of the bit depth.
    bool decodes(CodecID, u8 bit_depth) const;
    // Whether the driver decodes the stream into 4:2:0 surfaces of 8 or 10 bits, going by the profile and bit depth
    // its parameters name.
    bool decodes(ParsedCodec const&) const;
    // Whether the driver decodes the profile into 4:2:0 surfaces of the bit depth.
    bool decodes_profile(LadybirdMediaVAAPIProfile, u8 bit_depth) const;

    // Exports the surface as one dma-buf image with a plane for luma and one for interleaved chroma.
    ErrorOr<Gfx::LinuxDmaBufHandle> export_surface(u32 surface) const;
    // Waits for the decoding into the surface to finish, which must happen before another device reads it. Fails only
    // when the bitstream could not be decoded, and ends the process when the driver fails in any other way.
    ErrorOr<void> wait_for_surface(u32 surface) const;

private:
    struct DecodableProfile {
        int profile { 0 };
        // VA_RT_FORMAT_* bits.
        u32 render_target_formats { 0 };
    };

    VAAPIDisplay(LibVAFunctions const&, int fd, void* display, String vendor, Vector<DecodableProfile> decodable_profiles);

    bool decodes_profile(int profile, u8 bit_depth) const;

    LibVAFunctions const& m_libva;
    int m_fd { -1 };
    void* m_display { nullptr };
    String m_vendor;
    Vector<DecodableProfile> m_decodable_profiles;
};

}

#endif
