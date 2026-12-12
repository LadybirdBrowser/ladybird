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

#ifdef AK_OS_MACOS
#    include <LibGfx/MetalContext.h>
#endif

#ifdef USE_DIRECTX
#    include <LibGfx/D3DSharedTexture.h>
#    include <LibGfx/Direct3DContext.h>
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
#ifdef AK_OS_MACOS
    // For a store of the renderer that draws through wgpu: a texture over the IOSurface of the store on the device of
    // the renderer, which the renderer draws into.
    OwnPtr<Gfx::MetalTexture> renderer_texture {};
#endif
#ifdef USE_DIRECTX
    // For a store of the renderer that draws through wgpu: the texture that the surface is shown from, which the
    // renderer draws into.
    RefPtr<Gfx::D3DSharedTexture> renderer_texture {};
#endif
};

// The layouts that the presentation can import shared GPU backing stores in. Any layout the GPU renders to goes while
// this is empty.
void set_presentation_drm_format_modifiers(Vector<u64>);

#ifdef USE_VULKAN_DMABUF_IMAGES
// Shares backing stores on the renderer's device while the host painter paints on the CPU. Fails where the device cannot share images.
bool make_shared_gpu_backing_stores_on_renderer_device(RustFFI::FfiRendererVulkanDevice const&);
// Imports video dma-buf planes on the renderer's device whether or not it draws the stores.
void sample_video_surfaces_on_renderer_device(RustFFI::FfiRendererVulkanDevice const&);
Gfx::VulkanContext const* vulkan_context_for_video_surfaces();
#endif
#ifdef USE_DIRECTX
void make_shared_gpu_backing_stores_on_renderer_device(RustFFI::FfiRendererDirect3DDevice const&);
Gfx::Direct3DContext* direct3d_context_of_renderer_device();
#endif
// Whether shared GPU backing stores are made on the device of the renderer: images that the presentation imports, or on
// macOS, IOSurfaces with a texture over them.
bool makes_shared_gpu_backing_stores_on_renderer_device();

#ifdef AK_OS_MACOS
void draw_stores_on_renderer_device(RustFFI::FfiRendererMetalDevice const&);
Gfx::MetalContext* metal_context_of_renderer_device();
// Makes textures over video IOSurfaces on the renderer's device whether or not it draws the stores.
void sample_video_surfaces_on_renderer_device(RustFFI::FfiRendererMetalDevice const&);
Gfx::MetalContext* metal_context_for_video_surfaces();
// A surface over a new IOSurface that the window server can show, with a texture over the IOSurface on the device of
// the renderer, through which the renderer draws into it.
ErrorOr<NonnullRefPtr<PresentableSurface>> create_presentable_surface_on_renderer_device(Gfx::IntSize, OwnPtr<Gfx::MetalTexture>& renderer_texture);
#endif

ErrorOr<NewBackingStore> create_backing_store(RustFFI::StoreKind, Gfx::IntSize, RefPtr<Gfx::SkiaBackendContext> const&);

}
