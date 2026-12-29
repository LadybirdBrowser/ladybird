/*
 * Copyright (c) 2024-2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <LibCore/Timer.h>
#include <LibGfx/GpuDeviceIdentity.h>
#include <LibGfx/Size.h>

#ifdef USE_DIRECTX
#    include <LibGfx/Direct3DContext.h>
#endif

#ifdef USE_VULKAN
#    include <LibGfx/VulkanContext.h>
#endif

#ifdef AK_OS_MACOS
#    include <LibGfx/MetalContext.h>
#endif

class GrDirectContext;
class SkSurface;
enum class GrSyncCpu : bool;

namespace Gfx {

struct VulkanContext;
class Direct3DContext;
class MetalContext;
class PaintingSurface;

class SkiaBackendContext : public AtomicRefCounted<SkiaBackendContext> {
    AK_MAKE_NONCOPYABLE(SkiaBackendContext);
    AK_MAKE_NONMOVABLE(SkiaBackendContext);

public:
#ifdef USE_DIRECTX
    static RefPtr<SkiaBackendContext> create_direct3d_context(NonnullRefPtr<Direct3DContext>);
#endif

#ifdef USE_VULKAN
    static RefPtr<SkiaBackendContext> create_vulkan_context(VulkanContext const& vulkan_context);
#endif

#ifdef AK_OS_MACOS
    static RefPtr<SkiaBackendContext> create_metal_context(NonnullRefPtr<MetalContext>);
#endif

    // Lets Skia pick the raster pipelines for the CPU's instruction set, such as AVX2 or AVX-512 over the SSE2 baseline.
    static void initialize_cpu_raster_for_this_cpu();

    // The preferred GPU is used when there is one, so that the backing stores can be shared with the presentation.
    static void initialize_gpu_backend(Optional<GpuDeviceIdentity> const& preferred_device = {});
    static RefPtr<SkiaBackendContext> create_independent_gpu_backend(Optional<GpuDeviceIdentity> const& preferred_device = {});
    static RefPtr<SkiaBackendContext> the_main_thread_context();

    SkiaBackendContext() { }
    virtual ~SkiaBackendContext() { }

    // Submits the flushed work, and ends the process if the GPU was lost.
    void submit(GrSyncCpu);
    void exit_if_gpu_was_lost() const;
    void flush_and_submit(PaintingSurface&);
    void flush_and_submit_async(PaintingSurface&, Function<void()>&&);
    // Flushes the work drawn into every surface.
    void flush_and_submit_async(Function<void()>&&);
    void flush_and_submit_without_waiting();
    void submit_if_resource_cache_is_over_budget();
    void check_async_work_completion();
    // Purges the resources nothing uses once no work was flushed for a while, as after a flush. If still no work is
    // flushed for a longer while, the caches of glyphs and paths go too.
    void purge_unused_resources_once_idle();
    size_t resource_cache_bytes() const;
    // Whether a texture of this size fits within the largest the GPU allows. On macOS, asking Metal for a larger
    // texture over an IOSurface aborts the process, rather than failing.
    bool can_hold_texture_of_size(IntSize) const;
    virtual GrDirectContext* sk_context() const = 0;

    virtual MetalContext& metal_context() = 0;
    virtual VulkanContext const& vulkan_context() = 0;
    virtual Direct3DContext& direct3d_context() { VERIFY_NOT_REACHED(); }

private:
    // None while the GPU works, or where only a failed submission tells of its loss.
    virtual Optional<Error> reason_gpu_was_lost() const { return {}; }

    void perform_post_flush_cleanup();
    void release_caches_that_drawing_fills_again();

    RefPtr<Core::Timer> m_idle_cleanup_timer;
    RefPtr<Core::Timer> m_idle_cache_release_timer;
    size_t m_lowest_cache_usage_since_pressure_flush { 0 };
};

}
