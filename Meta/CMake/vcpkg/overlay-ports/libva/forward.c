/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <dlfcn.h>
#include <pthread.h>
#include <stddef.h>
#include <va/va.h>
#include <va/va_drm.h>
#include <va/va_str.h>
#include <va/va_vpp.h>

// The functions that FFmpeg and Ladybird call, each with what it does when the system's libva lacks it. Like libva
// for drivers without vaMapBuffer2, an older libva maps buffers through vaMapBuffer.
#define ENUMERATE_LIBVA_FUNCTIONS(F) \
    F(char const*, vaErrorStr, (VAStatus a), (a), "libva is unavailable") \
    F(char const*, vaProfileStr, (VAProfile a), (a), "") \
    F(char const*, vaEntrypointStr, (VAEntrypoint a), (a), "") \
    F(VAMessageCallback, vaSetErrorCallback, (VADisplay a, VAMessageCallback b, void* c), (a, b, c), NULL) \
    F(VAMessageCallback, vaSetInfoCallback, (VADisplay a, VAMessageCallback b, void* c), (a, b, c), NULL) \
    F(VAStatus, vaSetDriverName, (VADisplay a, char* b), (a, b), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaInitialize, (VADisplay a, int* b, int* c), (a, b, c), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaTerminate, (VADisplay a), (a), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaGetDisplayAttributes, (VADisplay a, VADisplayAttribute* b, int c), (a, b, c), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(char const*, vaQueryVendorString, (VADisplay a), (a), NULL) \
    F(int, vaMaxNumProfiles, (VADisplay a), (a), 0) \
    F(int, vaMaxNumEntrypoints, (VADisplay a), (a), 0) \
    F(VAStatus, vaQueryConfigProfiles, (VADisplay a, VAProfile* b, int* c), (a, b, c), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaQueryConfigEntrypoints, (VADisplay a, VAProfile b, VAEntrypoint* c, int* d), (a, b, c, d), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaGetConfigAttributes, (VADisplay a, VAProfile b, VAEntrypoint c, VAConfigAttrib* d, int e), (a, b, c, d, e), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaCreateConfig, (VADisplay a, VAProfile b, VAEntrypoint c, VAConfigAttrib* d, int e, VAConfigID* f), (a, b, c, d, e, f), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaDestroyConfig, (VADisplay a, VAConfigID b), (a, b), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaQuerySurfaceAttributes, (VADisplay a, VAConfigID b, VASurfaceAttrib* c, unsigned int* d), (a, b, c, d), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaCreateSurfaces, (VADisplay a, unsigned int b, unsigned int c, unsigned int d, VASurfaceID* e, unsigned int f, VASurfaceAttrib* g, unsigned int h), (a, b, c, d, e, f, g, h), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaDestroySurfaces, (VADisplay a, VASurfaceID * b, int c), (a, b, c), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaCreateContext, (VADisplay a, VAConfigID b, int c, int d, int e, VASurfaceID* f, int g, VAContextID* h), (a, b, c, d, e, f, g, h), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaDestroyContext, (VADisplay a, VAContextID b), (a, b), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaCreateBuffer, (VADisplay a, VAContextID b, VABufferType c, unsigned int d, unsigned int e, void* f, VABufferID* g), (a, b, c, d, e, f, g), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaMapBuffer, (VADisplay a, VABufferID b, void** c), (a, b, c), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaMapBuffer2, (VADisplay a, VABufferID b, void** c, uint32_t d), (a, b, c, d), vaMapBuffer(a, b, c)) \
    F(VAStatus, vaUnmapBuffer, (VADisplay a, VABufferID b), (a, b), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaDestroyBuffer, (VADisplay a, VABufferID b), (a, b), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaAcquireBufferHandle, (VADisplay a, VABufferID b, VABufferInfo* c), (a, b, c), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaReleaseBufferHandle, (VADisplay a, VABufferID b), (a, b), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaExportSurfaceHandle, (VADisplay a, VASurfaceID b, uint32_t c, uint32_t d, void* e), (a, b, c, d, e), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaBeginPicture, (VADisplay a, VAContextID b, VASurfaceID c), (a, b, c), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaRenderPicture, (VADisplay a, VAContextID b, VABufferID * c, int d), (a, b, c, d), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaEndPicture, (VADisplay a, VAContextID b), (a, b), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaSyncSurface, (VADisplay a, VASurfaceID b), (a, b), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaSyncBuffer, (VADisplay a, VABufferID b, uint64_t c), (a, b, c), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaQueryVideoProcFilterCaps, (VADisplay a, VAContextID b, VAProcFilterType c, void* d, unsigned int* e), (a, b, c, d, e), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaQueryVideoProcPipelineCaps, (VADisplay a, VAContextID b, VABufferID* c, unsigned int d, VAProcPipelineCaps* e), (a, b, c, d, e), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(int, vaMaxNumImageFormats, (VADisplay a), (a), 0) \
    F(VAStatus, vaQueryImageFormats, (VADisplay a, VAImageFormat* b, int* c), (a, b, c), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaCreateImage, (VADisplay a, VAImageFormat* b, int c, int d, VAImage* e), (a, b, c, d, e), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaDestroyImage, (VADisplay a, VAImageID b), (a, b), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaGetImage, (VADisplay a, VASurfaceID b, int c, int d, unsigned int e, unsigned int f, VAImageID g), (a, b, c, d, e, f, g), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaPutImage, (VADisplay a, VASurfaceID b, VAImageID c, int d, int e, unsigned int f, unsigned int g, int h, int i, unsigned int j, unsigned int k), (a, b, c, d, e, f, g, h, i, j, k), VA_STATUS_ERROR_UNIMPLEMENTED) \
    F(VAStatus, vaDeriveImage, (VADisplay a, VASurfaceID b, VAImage* c), (a, b, c), VA_STATUS_ERROR_UNIMPLEMENTED)

#define ENUMERATE_LIBVA_DRM_FUNCTIONS(F) \
    F(VADisplay, vaGetDisplayDRM, (int a), (a), NULL)

#define DECLARE_POINTER(return_type, name, parameters, arguments, fallback) \
    static return_type(*name##_pointer) parameters;
ENUMERATE_LIBVA_FUNCTIONS(DECLARE_POINTER)
ENUMERATE_LIBVA_DRM_FUNCTIONS(DECLARE_POINTER)
#undef DECLARE_POINTER

static pthread_once_t s_load_once = PTHREAD_ONCE_INIT;

static void load_system_libva(void)
{
    // libva-drm needs libva, so loading it brings both in.
    void* libva_drm = dlopen("libva-drm.so.2", RTLD_NOW | RTLD_LOCAL);
    if (!libva_drm)
        return;
    void* libva = dlopen("libva.so.2", RTLD_NOW | RTLD_LOCAL | RTLD_NOLOAD);
    if (!libva)
        return;

#define LOAD_POINTER(library, return_type, name, parameters, arguments, fallback) \
    *(void**)(&name##_pointer) = dlsym(library, #name);
#define LOAD_LIBVA_POINTER(...) LOAD_POINTER(libva, __VA_ARGS__)
#define LOAD_LIBVA_DRM_POINTER(...) LOAD_POINTER(libva_drm, __VA_ARGS__)
    ENUMERATE_LIBVA_FUNCTIONS(LOAD_LIBVA_POINTER)
    ENUMERATE_LIBVA_DRM_FUNCTIONS(LOAD_LIBVA_DRM_POINTER)
#undef LOAD_LIBVA_DRM_POINTER
#undef LOAD_LIBVA_POINTER
#undef LOAD_POINTER
}

#define DEFINE_FORWARDER(return_type, name, parameters, arguments, fallback) \
    __attribute__((visibility("default"))) return_type name parameters \
    { \
        pthread_once(&s_load_once, load_system_libva); \
        if (!name##_pointer) \
            return fallback; \
        return name##_pointer arguments; \
    }
ENUMERATE_LIBVA_FUNCTIONS(DEFINE_FORWARDER)
ENUMERATE_LIBVA_DRM_FUNCTIONS(DEFINE_FORWARDER)
#undef DEFINE_FORWARDER
