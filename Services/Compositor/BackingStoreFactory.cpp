/*
 * Copyright (c) 2024-2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <Compositor/BackingStoreFactory.h>
#include <Compositor/PaintingSurface.h>
#include <Compositor/SkiaBackendContext.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/SharedImageBuffer.h>

#ifdef USE_VULKAN_DMABUF_IMAGES
#    include <AK/Array.h>
#    include <AK/NeverDestroyed.h>
#    include <LibGfx/VulkanImage.h>
#    include <libdrm/drm_fourcc.h>
#endif

#ifdef USE_DIRECTX
#    include <AK/NeverDestroyed.h>
#    include <LibGfx/D3DSharedTexture.h>
#    include <LibGfx/Direct3DContext.h>
#endif

#ifdef AK_OS_MACOS
#    include <AK/NeverDestroyed.h>
#endif

namespace Compositor {

#ifdef AK_OS_MACOS
// The renderer owns the device. Textures made on it refer to it until they are gone.
static RefPtr<Gfx::MetalContext>& renderer_metal_context()
{
    static NeverDestroyed<RefPtr<Gfx::MetalContext>> context;
    return *context;
}

void draw_stores_on_renderer_device(RustFFI::FfiRendererMetalDevice const& device)
{
    VERIFY(!renderer_metal_context());
    renderer_metal_context() = Gfx::create_metal_context_over(device.device, device.queue);
}

static OwnPtr<Gfx::MetalTexture> create_renderer_texture(Gfx::SharedImageBuffer const& buffer)
{
    if (!renderer_metal_context())
        return {};
    return renderer_metal_context()->create_texture_from_iosurface(buffer.iosurface_handle(), Gfx::MetalTextureFormat::BGRA8, 0);
}

Gfx::MetalContext* metal_context_of_renderer_device()
{
    return renderer_metal_context().ptr();
}

static RefPtr<Gfx::MetalContext>& video_surface_metal_context()
{
    static NeverDestroyed<RefPtr<Gfx::MetalContext>> context;
    return *context;
}

void sample_video_surfaces_on_renderer_device(RustFFI::FfiRendererMetalDevice const& device)
{
    VERIFY(!video_surface_metal_context());
    video_surface_metal_context() = Gfx::create_metal_context_over(device.device, device.queue);
}

Gfx::MetalContext* metal_context_for_video_surfaces()
{
    return video_surface_metal_context().ptr();
}

ErrorOr<NonnullRefPtr<PresentableSurface>> create_presentable_surface_on_renderer_device(Gfx::IntSize size, OwnPtr<Gfx::MetalTexture>& renderer_texture)
{
    auto buffer = make<Gfx::SharedImageBuffer>(TRY(Gfx::SharedImageBuffer::try_create(size)));
    renderer_texture = create_renderer_texture(*buffer);
    auto painting_surface = Gfx::PaintingSurface::wrap_bitmap(*buffer->bitmap());
    auto const& buffer_of_surface = *buffer;
    painting_surface->adopt_shared_buffer(move(buffer));
    return PresentableSurface::create_over_iosurface(move(painting_surface), Gfx::PaintingSurface::Origin::TopLeft, buffer_of_surface);
}

// The window server shows the IOSurface, the renderer draws through a texture over it, and the host painter draws into its memory.
static ErrorOr<NewBackingStore> create_renderer_store_shown_by_window_server(Gfx::IntSize size)
{
    OwnPtr<Gfx::MetalTexture> renderer_texture;
    auto surface = TRY(create_presentable_surface_on_renderer_device(size, renderer_texture));
    return NewBackingStore {
        .surface = surface->painting_surface(),
        .window_server_surface = move(surface),
        .shared_image = {},
        .renderer_texture = move(renderer_texture),
    };
}
#endif

#if defined(USE_DIRECTX) || defined(USE_VULKAN)
static NonnullRefPtr<Gfx::PaintingSurface> create_gpu_painting_surface_with_bitmap_flush(Gfx::IntSize size, Gfx::SharedImageBuffer& buffer, RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context)
{
    auto surface = MUST(Gfx::PaintingSurface::try_create_with_size(size, Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, skia_backend_context, {}, Gfx::PaintingSurface::TextAntialiasing::LCD));
    surface->copy_to_bitmap_on_flush(*buffer.bitmap());
    return surface;
}
#endif

static NonnullRefPtr<Gfx::PaintingSurface> create_shareable_bitmap_backing_store([[maybe_unused]] Gfx::IntSize size, Gfx::SharedImageBuffer& buffer, RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context)
{
#ifdef AK_OS_MACOS
    if (skia_backend_context)
        return MUST(Gfx::PaintingSurface::create_from_shared_image_buffer(buffer, *skia_backend_context));
#else
#    if defined(USE_DIRECTX) || defined(USE_VULKAN)
    if (skia_backend_context)
        return create_gpu_painting_surface_with_bitmap_flush(size, buffer, skia_backend_context);
#    else
    (void)skia_backend_context;
#    endif
#endif

    return Gfx::PaintingSurface::wrap_bitmap(*buffer.bitmap(), Gfx::PaintingSurface::TextAntialiasing::LCD);
}

#if defined(USE_VULKAN_DMABUF_IMAGES) || defined(USE_DIRECTX)
struct GpuBackingStore {
    RefPtr<Gfx::PaintingSurface> surface;
    Gfx::SharedImage shared_image;
#    ifdef USE_VULKAN_DMABUF_IMAGES
    RefPtr<Gfx::VulkanImage> renderer_image {};
#    endif
#    ifdef USE_DIRECTX
    RefPtr<Gfx::D3DSharedTexture> renderer_texture {};
#    endif
};
#endif

static Vector<u64>& presentation_drm_format_modifiers()
{
    static Vector<u64> modifiers;
    return modifiers;
}

void set_presentation_drm_format_modifiers(Vector<u64> modifiers)
{
    presentation_drm_format_modifiers() = move(modifiers);
}

#ifdef USE_VULKAN_DMABUF_IMAGES
// A presentation on another GPU can only import a linear layout. On ours, the driver picks a layout that suits it among
// those the presentation can import, which matters to GPUs such as NVIDIA's that cannot render to a linear one at all.
static Vector<u64> shared_backing_store_drm_format_modifiers(Gfx::VulkanContext const& vulkan_context)
{
    if (!vulkan_context.is_preferred_device)
        return { DRM_FORMAT_MOD_LINEAR };

    auto modifiers = Gfx::renderable_drm_format_modifiers(vulkan_context, VK_FORMAT_B8G8R8A8_UNORM);
    // NB: The presentation can still show frames that it cannot import, after the view reads them back. One that only
    //     takes dma-bufs without a modifier, such as a compositor that draws with virgl in a virtual machine, reads them
    //     as linear.
    auto const& importable_modifiers = presentation_drm_format_modifiers();
    if (any_of(modifiers, [&](u64 modifier) { return importable_modifiers.contains_slow(modifier); }))
        modifiers.remove_all_matching([&](u64 modifier) { return !importable_modifiers.contains_slow(modifier); });
    else if (importable_modifiers.contains_slow(DRM_FORMAT_MOD_INVALID) && modifiers.contains_slow(DRM_FORMAT_MOD_LINEAR))
        return { DRM_FORMAT_MOD_LINEAR };
    // NB: A linear layout is the slowest to paint into, so it is only used when there is nothing else.
    if (any_of(modifiers, [](u64 modifier) { return modifier != DRM_FORMAT_MOD_LINEAR; }))
        modifiers.remove_all_matching([](u64 modifier) { return modifier == DRM_FORMAT_MOD_LINEAR; });
    return modifiers;
}

static ErrorOr<NonnullRefPtr<Gfx::VulkanImage>> create_shared_backing_store_image(Gfx::VulkanContext const& vulkan_context, Gfx::IntSize size)
{
    auto const modifiers = shared_backing_store_drm_format_modifiers(vulkan_context);
    // NB: The compositor of the desktop can scan a store out to the display, which is only safe when the memory was
    //     allocated for that. A presentation on another GPU only composites the store.
    if (vulkan_context.is_preferred_device) {
        auto image = Gfx::create_scanout_capable_shared_vulkan_image(vulkan_context, size.width(), size.height(), VK_FORMAT_B8G8R8A8_UNORM, modifiers.span());
        if (!image.is_error())
            return image.release_value();
        static bool reported_failure = false;
        if (!reported_failure) {
            dbgln("Failed to allocate a shared GPU backing store that a display can scan out ({}), allocating it through Vulkan", image.error());
            reported_failure = true;
        }
    }
    return Gfx::create_shared_vulkan_image(vulkan_context, size.width(), size.height(), VK_FORMAT_B8G8R8A8_UNORM, modifiers.span());
}

static ErrorOr<GpuBackingStore> create_shared_gpu_backing_store(Gfx::IntSize size, Gfx::SkiaBackendContext& skia_backend_context)
{
    auto const& vulkan_context = skia_backend_context.vulkan_context();
    auto image = TRY(create_shared_backing_store_image(vulkan_context, size));
    auto shared_image = Gfx::duplicate_shared_image(*image);

    return GpuBackingStore {
        .surface = Gfx::PaintingSurface::create_from_vkimage(skia_backend_context, move(image), Gfx::PaintingSurface::Origin::TopLeft, Gfx::PaintingSurface::TextAntialiasing::LCD),
        .shared_image = move(shared_image),
    };
}

// The renderer owns the device. Images made on it refer to it until they are gone.
static Optional<Gfx::VulkanContext>& renderer_vulkan_context()
{
    static NeverDestroyed<Optional<Gfx::VulkanContext>> context;
    return *context;
}

static Optional<Gfx::VulkanContext> vulkan_context_of_renderer_device(RustFFI::FfiRendererVulkanDevice const& device)
{
    // NB: The images are made through functions of Vulkan 1.1.
    if (device.api_version < VK_API_VERSION_1_1)
        return {};
    auto* logical_device = static_cast<VkDevice>(device.device);
    auto get_memory_fd = reinterpret_cast<PFN_vkGetMemoryFdKHR>(vkGetDeviceProcAddr(logical_device, "vkGetMemoryFdKHR"));
    auto get_memory_fd_properties = reinterpret_cast<PFN_vkGetMemoryFdPropertiesKHR>(vkGetDeviceProcAddr(logical_device, "vkGetMemoryFdPropertiesKHR"));
    auto get_image_drm_format_modifier_properties = reinterpret_cast<PFN_vkGetImageDrmFormatModifierPropertiesEXT>(vkGetDeviceProcAddr(logical_device, "vkGetImageDrmFormatModifierPropertiesEXT"));
    if (!get_memory_fd || !get_memory_fd_properties || !get_image_drm_format_modifier_properties)
        return {};
    auto* physical_device = static_cast<VkPhysicalDevice>(device.physical_device);
    return Gfx::VulkanContext {
        .api_version = device.api_version,
        .instance = static_cast<VkInstance>(device.instance),
        .physical_device = physical_device,
        .device_identity = Gfx::gpu_device_identity_of(physical_device),
        .is_preferred_device = device.presentation_is_on_this_device,
        .logical_device = logical_device,
        .graphics_queue = static_cast<VkQueue>(device.queue),
        .graphics_queue_family = device.queue_family,
        .enabled_device_extensions = {},
        .can_sample_through_ycbcr_conversion = false,
        // NB: Without a command buffer, the images stay in their initial layout, and the renderer moves them out of it.
        .command_pool = VK_NULL_HANDLE,
        .command_buffer = VK_NULL_HANDLE,
        .render_node = Gfx::render_node_of(physical_device),
        .ext_procs = {
            .get_memory_fd = get_memory_fd,
            .get_memory_fd_properties = get_memory_fd_properties,
            .get_image_drm_format_modifier_properties = get_image_drm_format_modifier_properties,
        },
    };
}

bool make_shared_gpu_backing_stores_on_renderer_device(RustFFI::FfiRendererVulkanDevice const& device)
{
    VERIFY(!renderer_vulkan_context().has_value());
    renderer_vulkan_context() = vulkan_context_of_renderer_device(device);
    return renderer_vulkan_context().has_value();
}

// The device of the renderer for the planes of video frames, which owns it. The images made on it refer to this until
// they are gone, so it is never destroyed.
static Optional<Gfx::VulkanContext>& video_surface_vulkan_context()
{
    static NeverDestroyed<Optional<Gfx::VulkanContext>> context;
    return *context;
}

void sample_video_surfaces_on_renderer_device(RustFFI::FfiRendererVulkanDevice const& device)
{
    VERIFY(!video_surface_vulkan_context().has_value());
    video_surface_vulkan_context() = vulkan_context_of_renderer_device(device);
}

Gfx::VulkanContext const* vulkan_context_for_video_surfaces()
{
    auto const& context = video_surface_vulkan_context();
    return context.has_value() ? &context.value() : nullptr;
}

// The surface holds a copy of the image in memory only while C++ needs one.
static ErrorOr<GpuBackingStore> create_shared_renderer_backing_store(Gfx::IntSize size)
{
    auto image = TRY(create_shared_backing_store_image(*renderer_vulkan_context(), size));
    auto shared_image = Gfx::duplicate_shared_image(*image);

    return GpuBackingStore {
        .surface = TRY(Gfx::PaintingSurface::create_with_discardable_pixels(size, Gfx::PaintingSurface::TextAntialiasing::LCD)),
        .shared_image = move(shared_image),
        .renderer_image = move(image),
    };
}
#endif

#ifdef USE_DIRECTX
// The renderer owns the device. Textures made on it refer to it until they are gone.
static RefPtr<Gfx::Direct3DContext>& renderer_direct3d_context()
{
    static NeverDestroyed<RefPtr<Gfx::Direct3DContext>> context;
    return *context;
}

void make_shared_gpu_backing_stores_on_renderer_device(RustFFI::FfiRendererDirect3DDevice const& device)
{
    VERIFY(!renderer_direct3d_context());
    renderer_direct3d_context() = Gfx::create_direct3d_context_over(static_cast<IDXGIAdapter1*>(device.adapter), static_cast<ID3D12Device*>(device.device), static_cast<ID3D12CommandQueue*>(device.queue));
}

Gfx::Direct3DContext* direct3d_context_of_renderer_device()
{
    return renderer_direct3d_context().ptr();
}

// The surface holds pixels in memory where C++ needs to read or write a copy of the texture. FIXME: Give back that
// memory once the texture alone is current.
static ErrorOr<GpuBackingStore> create_shared_renderer_backing_store(Gfx::IntSize size)
{
    auto texture = TRY(Gfx::D3DSharedTexture::create(*renderer_direct3d_context(), size, Gfx::D3DSharedTexture::Format::B8G8R8A8));
    auto shared_image = Gfx::duplicate_shared_image(*texture);

    return GpuBackingStore {
        .surface = TRY(Gfx::PaintingSurface::try_create_with_size(size, Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, {}, {}, Gfx::PaintingSurface::TextAntialiasing::LCD)),
        .shared_image = move(shared_image),
        .renderer_texture = move(texture),
    };
}
#endif

bool makes_shared_gpu_backing_stores_on_renderer_device()
{
#ifdef USE_VULKAN_DMABUF_IMAGES
    return renderer_vulkan_context().has_value();
#elif defined(AK_OS_MACOS)
    return !renderer_metal_context().is_null();
#elif defined(USE_DIRECTX)
    return !renderer_direct3d_context().is_null();
#else
    return false;
#endif
}

#ifdef USE_DIRECTX
static ErrorOr<GpuBackingStore> create_shared_gpu_backing_store(Gfx::IntSize size, Gfx::SkiaBackendContext& skia_backend_context)
{
    auto texture = TRY(Gfx::D3DSharedTexture::create(skia_backend_context.direct3d_context(), size));
    auto shared_image = Gfx::duplicate_shared_image(*texture);

    return GpuBackingStore {
        .surface = TRY(Gfx::PaintingSurface::create_from_d3d_texture(skia_backend_context, move(texture))),
        .shared_image = move(shared_image),
    };
}
#endif

static ErrorOr<NewBackingStore> create_shared_bitmap_backing_store(Gfx::IntSize size, RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context)
{
    auto shared_image_buffer = make<Gfx::SharedImageBuffer>(Gfx::SharedImageBuffer::create(size));
    auto surface = create_shareable_bitmap_backing_store(size, *shared_image_buffer, skia_backend_context);
    auto shared_image = shared_image_buffer->export_shared_image();
#ifdef AK_OS_MACOS
    auto renderer_texture = create_renderer_texture(*shared_image_buffer);
#endif
    surface->adopt_shared_buffer(move(shared_image_buffer));
    return NewBackingStore {
        .surface = move(surface),
        .window_server_surface = nullptr,
        .shared_image = move(shared_image),
#ifdef AK_OS_MACOS
        .renderer_texture = move(renderer_texture),
#endif
    };
}

static ErrorOr<NewBackingStore> create_shared_gpu_image_backing_store([[maybe_unused]] Gfx::IntSize size, [[maybe_unused]] RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context)
{
#if defined(USE_VULKAN_DMABUF_IMAGES) || defined(USE_DIRECTX)
    if (!skia_backend_context && !makes_shared_gpu_backing_stores_on_renderer_device())
        return Error::from_string_literal("Shared GPU images need a GPU");
    auto backing_store = [&]() -> ErrorOr<GpuBackingStore> {
        if (!skia_backend_context)
            return create_shared_renderer_backing_store(size);
        return create_shared_gpu_backing_store(size, *skia_backend_context);
    }();
    if (backing_store.is_error()) {
        static bool reported_failure = false;
        if (!reported_failure) {
            dbgln("Failed to allocate shared GPU backing store ({}), falling back to shareable bitmaps", backing_store.error());
            reported_failure = true;
        }
        return backing_store.release_error();
    }
    auto store = backing_store.release_value();
    return NewBackingStore {
        .surface = store.surface.release_nonnull(),
        .window_server_surface = nullptr,
        .shared_image = move(store.shared_image),
#    ifdef USE_VULKAN_DMABUF_IMAGES
        .renderer_image = move(store.renderer_image),
#    endif
#    ifdef USE_DIRECTX
        .renderer_texture = move(store.renderer_texture),
#    endif
    };
#else
    return Error::from_string_literal("Shared GPU images are not supported on this platform");
#endif
}

ErrorOr<NewBackingStore> create_backing_store(RustFFI::StoreKind kind, Gfx::IntSize size, RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context)
{
    switch (kind) {
    case RustFFI::StoreKind::Offscreen: {
#ifdef USE_DIRECTX
        constexpr auto view = Gfx::PaintingSurface::HostView::Immediate;
#else
        constexpr auto view = Gfx::PaintingSurface::HostView::Deferred;
#endif
        return NewBackingStore {
            .surface = TRY(Gfx::PaintingSurface::try_create_with_size(size, Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, skia_backend_context, {}, Gfx::PaintingSurface::TextAntialiasing::Grayscale, Gfx::PixelRange::Standard, view)),
            .window_server_surface = nullptr,
            .shared_image = {},
        };
    }
    case RustFFI::StoreKind::SharedBitmap:
        return create_shared_bitmap_backing_store(size, skia_backend_context);
    case RustFFI::StoreKind::SharedGpuImage:
        return create_shared_gpu_image_backing_store(size, skia_backend_context);
    case RustFFI::StoreKind::ShownByWindowServer: {
#ifdef AK_OS_MACOS
        if (renderer_metal_context())
            return create_renderer_store_shown_by_window_server(size);
#endif
        auto surface = TRY(PresentableSurface::try_create_for_stores(size, skia_backend_context));
        return NewBackingStore {
            .surface = surface->painting_surface(),
            .window_server_surface = move(surface),
            .shared_image = {},
        };
    }
    }
    VERIFY_NOT_REACHED();
}

}
