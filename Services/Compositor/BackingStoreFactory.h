/*
 * Copyright (c) 2024-2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/RefPtr.h>
#include <AK/Vector.h>
#include <Compositor/CompositorCoreRustFFI.h>
#include <Compositor/PaintingSurface.h>
#include <Compositor/PresentableSurface.h>
#include <LibGfx/Forward.h>
#include <LibGfx/SharedImage.h>
#include <LibGfx/Size.h>

#ifdef USE_VULKAN_DMABUF_IMAGES
#    include <LibGfx/VulkanImage.h>
#endif

namespace Compositor {

// A store of the kind that the backing stores of a context in the Rust core asked for: the surface frames are rendered
// into, the surface the window server shows it as, the memory it shares with the presentation, and the image the
// presentation imports it from.
struct NewBackingStore {
    NonnullRefPtr<Gfx::PaintingSurface> surface;
    RefPtr<PresentableSurface> window_server_surface;
    Optional<Gfx::SharedImage> shared_image;
#ifdef USE_VULKAN_DMABUF_IMAGES
    // For a store of the renderer that draws through wgpu: the image that the surface is shown from, which the renderer
    // draws into.
    RefPtr<Gfx::VulkanImage> renderer_image {};
#endif
};

// The layouts that the presentation can import shared GPU backing stores in. Any layout the GPU renders to goes while
// this is empty.
void set_presentation_drm_format_modifiers(Vector<u64>);

#ifdef USE_VULKAN_DMABUF_IMAGES
// Shares backing stores on the renderer's device while the host painter paints on the CPU. Fails where the device cannot share images.
bool make_shared_gpu_backing_stores_on_renderer_device(RustFFI::FfiRendererVulkanDevice const&);
#endif
// Whether shared GPU backing stores are made on the device of the renderer: images that the presentation imports, or on
// macOS, IOSurfaces with a texture over them.
bool makes_shared_gpu_backing_stores_on_renderer_device();

ErrorOr<NewBackingStore> create_backing_store(RustFFI::StoreKind, Gfx::IntSize, RefPtr<Gfx::SkiaBackendContext> const&);

}
