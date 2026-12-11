/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/ByteString.h>
#include <AK/NeverDestroyed.h>
#include <AK/OwnPtr.h>
#include <AK/ScopeGuard.h>
#include <AK/StringView.h>
#include <LibMediaCodecs/FFmpeg/FFmpegHardwareDecoderShim.h>
#include <LibMediaCodecs/GpuDeviceFailure.h>
#include <LibMediaCodecs/VAAPI/VAAPIDisplay.h>
#include <dlfcn.h>
#include <libdrm/drm_fourcc.h>
#include <string.h>
#include <unistd.h>
#include <va/va.h>
#include <va/va_drm.h>
#include <va/va_drmcommon.h>

namespace Media {

namespace {

// The profiles that decode to the 4:2:0 formats that export.
constexpr Array profiles_that_export {
    VAProfileVP9Profile0,
    VAProfileVP9Profile2,
    VAProfileAV1Profile0,
    VAProfileH264ConstrainedBaseline,
    VAProfileH264Main,
    VAProfileH264High,
    VAProfileHEVCMain,
    VAProfileHEVCMain10,
};

Optional<u32> render_target_format_for(u8 bit_depth)
{
    switch (bit_depth) {
    case 8:
        return VA_RT_FORMAT_YUV420;
    case 10:
        return VA_RT_FORMAT_YUV420_10;
    default:
        return {};
    }
}

}

// Loaded rather than linked, so that the bundled FFmpeg's forwarder never stands in for a system FFmpeg's libva.
#define ENUMERATE_LIBVA_FUNCTIONS(F) \
    F(vaErrorStr)                    \
    F(vaSetErrorCallback)            \
    F(vaSetInfoCallback)             \
    F(vaInitialize)                  \
    F(vaTerminate)                   \
    F(vaQueryVendorString)           \
    F(vaMaxNumProfiles)              \
    F(vaQueryConfigProfiles)         \
    F(vaMaxNumEntrypoints)           \
    F(vaQueryConfigEntrypoints)      \
    F(vaGetConfigAttributes)         \
    F(vaExportSurfaceHandle)         \
    F(vaSyncSurface)

struct LibVAFunctions {
#define DECLARE_FUNCTION(name) decltype(&::name) name { nullptr };
    ENUMERATE_LIBVA_FUNCTIONS(DECLARE_FUNCTION)
    DECLARE_FUNCTION(vaGetDisplayDRM)
#undef DECLARE_FUNCTION
};

namespace {

ErrorOr<LibVAFunctions> load_libva_functions()
{
    // libva-drm needs libva, so loading it brings both in.
    auto* libva_drm = dlopen("libva-drm.so.2", RTLD_NOW | RTLD_LOCAL);
    if (libva_drm == nullptr)
        return Error::from_string_literal("libva is unavailable");
    auto* libva = dlopen("libva.so.2", RTLD_NOW | RTLD_LOCAL | RTLD_NOLOAD);
    if (libva == nullptr)
        return Error::from_string_literal("libva is unavailable");

    LibVAFunctions functions;
#define RESOLVE_FUNCTION(library, name)                                                 \
    functions.name = reinterpret_cast<decltype(functions.name)>(dlsym(library, #name)); \
    if (functions.name == nullptr)                                                      \
        return Error::from_string_literal("libva lacks " #name);
#define RESOLVE_LIBVA_FUNCTION(name) RESOLVE_FUNCTION(libva, name)
    ENUMERATE_LIBVA_FUNCTIONS(RESOLVE_LIBVA_FUNCTION)
    RESOLVE_FUNCTION(libva_drm, vaGetDisplayDRM)
#undef RESOLVE_LIBVA_FUNCTION
#undef RESOLVE_FUNCTION
    return functions;
}

ErrorOr<LibVAFunctions const*> try_libva()
{
    static auto const functions = load_libva_functions();
    if (functions.is_error())
        return Error::copy(functions.error());
    return &functions.value();
}

void log_driver_error(void*, char const* message)
{
    dbgln("VA-API: {}", StringView { message, strlen(message) }.trim_whitespace());
}

}

static NeverDestroyed<OwnPtr<VAAPIDisplay>> s_process_display;

ErrorOr<void> VAAPIDisplay::create_for_process(Gfx::DrmRenderNode render_node)
{
    VERIFY(!*s_process_display);
    *s_process_display = TRY(create(render_node));
    return {};
}

VAAPIDisplay* VAAPIDisplay::the()
{
    return s_process_display->ptr();
}

ErrorOr<NonnullOwnPtr<VAAPIDisplay>> VAAPIDisplay::create(Gfx::DrmRenderNode render_node)
{
    auto const& libva = *TRY(try_libva());
    auto fd = TRY(render_node.open());
    ArmedScopeGuard close_fd = [&] { close(fd); };

    auto* display = libva.vaGetDisplayDRM(fd);
    if (display == nullptr)
        return Error::from_string_literal("libva is unavailable, or cannot open a display on the render node");
    ArmedScopeGuard terminate_display = [&] { libva.vaTerminate(display); };

    libva.vaSetErrorCallback(display, log_driver_error, nullptr);
    libva.vaSetInfoCallback(display, nullptr, nullptr);

    int major_version = 0;
    int minor_version = 0;
    if (auto status = libva.vaInitialize(display, &major_version, &minor_version); status != VA_STATUS_SUCCESS) {
        dbgln("VA-API could not be initialized: {}", libva.vaErrorStr(status));
        return Error::from_string_literal("VA-API could not be initialized");
    }

    auto const* vendor_string = libva.vaQueryVendorString(display);
    auto vendor = String::from_utf8_with_replacement_character(StringView { vendor_string, vendor_string != nullptr ? strlen(vendor_string) : 0 });

    Vector<VAProfile> profiles;
    profiles.resize(max(libva.vaMaxNumProfiles(display), 0));
    int profile_count = 0;
    if (libva.vaQueryConfigProfiles(display, profiles.data(), &profile_count) != VA_STATUS_SUCCESS)
        return Error::from_string_literal("VA-API could not list the driver's profiles");
    profiles.resize(profile_count);

    Vector<VAEntrypoint> entrypoints;
    entrypoints.resize(max(libva.vaMaxNumEntrypoints(display), 0));
    Vector<DecodableProfile> decodable;
    for (auto profile : profiles) {
        if (!profiles_that_export.contains_slow(profile))
            continue;
        int entrypoint_count = 0;
        if (libva.vaQueryConfigEntrypoints(display, profile, entrypoints.data(), &entrypoint_count) != VA_STATUS_SUCCESS)
            continue;
        if (!entrypoints.span().trim(entrypoint_count).contains_slow(VAEntrypointVLD))
            continue;
        VAConfigAttrib render_target_format { VAConfigAttribRTFormat, 0 };
        if (libva.vaGetConfigAttributes(display, profile, VAEntrypointVLD, &render_target_format, 1) != VA_STATUS_SUCCESS || render_target_format.value == VA_ATTRIB_NOT_SUPPORTED)
            continue;
        TRY(decodable.try_append({ profile, render_target_format.value }));
    }

    auto result = TRY(adopt_nonnull_own_or_enomem(new (nothrow) VAAPIDisplay(libva, fd, display, move(vendor), move(decodable))));
    terminate_display.disarm();
    close_fd.disarm();
    return result;
}

VAAPIDisplay::VAAPIDisplay(LibVAFunctions const& libva, int fd, void* display, String vendor, Vector<DecodableProfile> decodable_profiles)
    : m_libva(libva)
    , m_fd(fd)
    , m_display(display)
    , m_vendor(move(vendor))
    , m_decodable_profiles(move(decodable_profiles))
{
}

VAAPIDisplay::~VAAPIDisplay()
{
    m_libva.vaTerminate(m_display);
    close(m_fd);
}

bool VAAPIDisplay::decodes_profile(int profile, u8 bit_depth) const
{
    auto render_target_format = render_target_format_for(bit_depth);
    if (!render_target_format.has_value())
        return false;
    for (auto const& decodable : m_decodable_profiles) {
        if (decodable.profile == profile)
            return (decodable.render_target_formats & *render_target_format) != 0;
    }
    return false;
}

bool VAAPIDisplay::decodes_profile(LadybirdMediaVAAPIProfile profile, u8 bit_depth) const
{
    switch (profile) {
    case LadybirdMediaVAAPIProfile::VP9Profile0:
        return decodes_profile(VAProfileVP9Profile0, bit_depth);
    case LadybirdMediaVAAPIProfile::VP9Profile2:
        return decodes_profile(VAProfileVP9Profile2, bit_depth);
    case LadybirdMediaVAAPIProfile::AV1Profile0:
        return decodes_profile(VAProfileAV1Profile0, bit_depth);
    case LadybirdMediaVAAPIProfile::H264ConstrainedBaseline:
        return decodes_profile(VAProfileH264ConstrainedBaseline, bit_depth);
    case LadybirdMediaVAAPIProfile::H264Main:
        return decodes_profile(VAProfileH264Main, bit_depth);
    case LadybirdMediaVAAPIProfile::H264High:
        return decodes_profile(VAProfileH264High, bit_depth);
    case LadybirdMediaVAAPIProfile::HEVCMain:
        return decodes_profile(VAProfileHEVCMain, bit_depth);
    case LadybirdMediaVAAPIProfile::HEVCMain10:
        return decodes_profile(VAProfileHEVCMain10, bit_depth);
    }
    VERIFY_NOT_REACHED();
}

bool VAAPIDisplay::decodes(CodecID codec_id, u8 bit_depth) const
{
    switch (codec_id) {
    case CodecID::VP9:
        return decodes_profile(bit_depth == 8 ? VAProfileVP9Profile0 : VAProfileVP9Profile2, bit_depth);
    case CodecID::AV1:
        return decodes_profile(VAProfileAV1Profile0, bit_depth);
    case CodecID::H264:
        return bit_depth == 8 && decodes_profile(VAProfileH264High, bit_depth);
    case CodecID::H265:
        return decodes_profile(bit_depth == 8 ? VAProfileHEVCMain : VAProfileHEVCMain10, bit_depth);
    default:
        return false;
    }
}

ErrorOr<Gfx::LinuxDmaBufHandle> VAAPIDisplay::export_surface(u32 surface) const
{
    VADRMPRIMESurfaceDescriptor descriptor {};
    auto status = m_libva.vaExportSurfaceHandle(m_display, surface, VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2, VA_EXPORT_SURFACE_READ_ONLY | VA_EXPORT_SURFACE_SEPARATE_LAYERS, &descriptor);
    if (status != VA_STATUS_SUCCESS) {
        dbgln("VA-API could not export a surface: {}", m_libva.vaErrorStr(status));
        return Error::from_string_literal("VA-API could not export a surface");
    }

    Gfx::LinuxDmaBufHandle handle;
    handle.size = { descriptor.width, descriptor.height };
    // The descriptors are ours to close from here on.
    auto object_count = min(descriptor.num_objects, array_size(descriptor.objects));
    for (u32 index = 0; index < object_count; index++)
        handle.objects.append(IPC::File::adopt_fd(descriptor.objects[index].fd));
    // Planes in buffers of their own can only be imported where the GPU binds disjoint images without dedicated memory.
    if (object_count != 1 || descriptor.num_objects != 1)
        return Error::from_string_literal("VA-API exported a surface in more than one buffer");
    handle.modifier = descriptor.objects[0].drm_format_modifier;

    // The surface's format defines the layout. Drivers label NV12's chroma layer either RG88 or GR88.
    u32 luma_format = 0;
    Array<u32, 2> chroma_formats {};
    switch (descriptor.fourcc) {
    case VA_FOURCC_NV12:
        handle.drm_format = DRM_FORMAT_NV12;
        luma_format = DRM_FORMAT_R8;
        chroma_formats = { DRM_FORMAT_GR88, DRM_FORMAT_RG88 };
        break;
    case VA_FOURCC_P010:
        handle.drm_format = DRM_FORMAT_P010;
        luma_format = DRM_FORMAT_R16;
        chroma_formats = { DRM_FORMAT_GR1616, DRM_FORMAT_RG1616 };
        break;
    default:
        return Error::from_string_literal("VA-API exported a surface in a format that cannot be displayed");
    }
    if (descriptor.num_layers != 2)
        return Error::from_string_literal("VA-API exported a surface in an unexpected number of layers");
    if (descriptor.layers[0].drm_format != luma_format || !chroma_formats.span().contains_slow(descriptor.layers[1].drm_format))
        return Error::from_string_literal("VA-API exported a surface's planes in formats that do not match the surface's");

    for (u32 index = 0; index < descriptor.num_layers; index++) {
        auto const& layer = descriptor.layers[index];
        if (layer.num_planes != 1 || layer.object_index[0] >= descriptor.num_objects)
            return Error::from_string_literal("VA-API exported a surface's plane in an unexpected layout");
        handle.planes.append({ layer.object_index[0], layer.offset[0], layer.pitch[0] });
    }
    return handle;
}

ErrorOr<void> VAAPIDisplay::wait_for_surface(u32 surface) const
{
    auto status = m_libva.vaSyncSurface(m_display, surface);
    if (status == VA_STATUS_SUCCESS)
        return {};
    if (status == VA_STATUS_ERROR_DECODING_ERROR)
        return Error::from_string_literal("VA-API could not decode the bitstream into a surface");
    end_process_after_gpu_device_failure(ByteString::formatted("VA-API could not finish decoding into a surface: {}", m_libva.vaErrorStr(status)));
}

}
