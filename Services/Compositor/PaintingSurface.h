/*
 * Copyright (c) 2024-2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/kmalloc.h>
#include <Compositor/SkiaBackendContext.h>
#include <LibGfx/Color.h>
#include <LibGfx/ColorSpace.h>
#include <LibGfx/PixelRange.h>
#include <LibGfx/Size.h>

#ifdef USE_VULKAN_DMABUF_IMAGES
namespace Gfx {

struct VulkanImage;

}
#endif

#ifdef USE_DIRECTX
#    include <AK/Error.h>

namespace Gfx {

class D3DSharedTexture;

}
#endif

#ifdef AK_OS_MACOS
#    include <LibGfx/MetalContext.h>
#endif

class SkCanvas;
class SkPaint;
class SkImage;
class SkSurface;
template<typename T>
class sk_sp;

namespace Compositor::RustFFI {

enum class SurfaceAccess : u8;
struct FfiSurfacePixels;

}

namespace Gfx {

class SharedImage;
class SharedImageBuffer;

// A surface that the Compositor paints into. A pointer to it is the Rust core's surface itself, which the core and the
// C++ around it share by reference counting. Only the Compositor's main thread may reference or release it.
class PaintingSurface {
    AK_MAKE_NONCOPYABLE(PaintingSurface);
    AK_MAKE_NONMOVABLE(PaintingSurface);

public:
    enum class Origin {
        TopLeft,
        BottomLeft,
    };

    enum class TextAntialiasing {
        Grayscale,
        LCD,
    };

    enum class HostView {
        Immediate,
        Deferred,
    };

    // A surface whose pixels are in the color space, which is sRGB unless one is given.
    // Fails when neither a GPU surface nor a bitmap of the size can be allocated.
    static ErrorOr<NonnullRefPtr<PaintingSurface>> try_create_with_size(IntSize size, BitmapFormat color_type, AlphaType alpha_type, RefPtr<SkiaBackendContext> = {}, ColorSpace const& = {}, TextAntialiasing = TextAntialiasing::Grayscale, PixelRange = PixelRange::Standard, HostView = HostView::Immediate);
    static NonnullRefPtr<PaintingSurface> wrap_bitmap(Bitmap&, TextAntialiasing = TextAntialiasing::Grayscale);

#ifdef AK_OS_MACOS
    static ErrorOr<NonnullRefPtr<PaintingSurface>> create_from_shared_image_buffer(SharedImageBuffer&, NonnullRefPtr<SkiaBackendContext>, Origin = Origin::TopLeft);
#endif

#ifdef USE_VULKAN_DMABUF_IMAGES
    static NonnullRefPtr<PaintingSurface> create_from_vkimage(NonnullRefPtr<SkiaBackendContext> context, NonnullRefPtr<VulkanImage> vulkan_image, Origin origin, TextAntialiasing = TextAntialiasing::Grayscale);
#endif

#if defined(USE_VULKAN_DMABUF_IMAGES) || defined(AK_OS_MACOS)
    // A surface in memory whose pixels take no memory until they are written
    static ErrorOr<NonnullRefPtr<PaintingSurface>> create_with_discardable_pixels(IntSize, TextAntialiasing = TextAntialiasing::Grayscale);
#endif

#ifdef USE_DIRECTX
    // Wrap the texture so Skia can sample it directly as well as draw into it.
    static ErrorOr<NonnullRefPtr<PaintingSurface>> create_from_d3d_texture_also_drawn_from(NonnullRefPtr<SkiaBackendContext>, NonnullRefPtr<D3DSharedTexture>, Origin = Origin::TopLeft);
    // Over a buffer of a swap chain, an ID3D12Resource of the size in the state that presenting leaves it in.
    static ErrorOr<NonnullRefPtr<PaintingSurface>> create_over_swap_chain_buffer(NonnullRefPtr<SkiaBackendContext>, void* buffer, IntSize);
    // Flushes what was drawn into a buffer of a swap chain, and leaves it ready to be presented.
    void flush_for_presentation();
#endif

    // The pixels of the bitmap are in the color space, which is sRGB unless one is given. The surface converts them
    // from or to the color space of its own pixels.
    bool read_pixels(Bitmap&, IntPoint source_position = {}, ColorSpace const& = {}) const;
    void copy_from_surface(PaintingSurface&);
    // A filtered tile draw samples the border of neighbouring pixels outside the source rect.
    bool draw_into(SkCanvas&, IntRect const& source_rect, IntRect const& target_rect, bool filtered, SkPaint const&) const;
    void notify_content_will_change();

    // The colors that something other than Skia draws into the surface are not multiplied by their alpha. Snapshots of
    // the surface and bitmaps read from it then hold what the pixels show, as those of any other surface do.
    void set_holds_unpremultiplied_pixels();

    void set_is_drawn_outside_skia();
    // Gives the memory of the pixels of a surface made with discardable pixels back to the system, after which they
    // read as transparent. Answers false, and does nothing, for other surfaces.
    bool discard_pixels();

    IntSize size() const;
    PixelRange pixel_range() const;
    IntRect rect() const;

    SkSurface& host_view(Compositor::RustFFI::SurfaceAccess) const;
    SkCanvas& host_canvas() const;
    sk_sp<SkImage> host_image_snapshot() const;
    void write_host_pixels(Bitmap const&, IntPoint destination_position = {}, ColorSpace const& = {});

    bool lend_backing_pixels(Compositor::RustFFI::FfiSurfacePixels&, bool will_write) const;

    RefPtr<SkiaBackendContext> skia_backend_context() const;

    // Whether the surface draws into an image shared with another process, rather than one Skia allocated.
    bool wraps_shared_image() const;

    void adopt_shared_buffer(NonnullOwnPtr<SharedImageBuffer>);
    void copy_to_bitmap_on_flush(Bitmap&);
    void flush();
    // Submits what was drawn into the surface to the GPU, if the surface is on one, and flushes.
    void flush_and_submit();
    // The same, with a callback that runs once the GPU has finished that work, which is at once without a GPU.
    void flush_and_submit_async(Function<void()>&& did_finish);

    void ref() const;
    void unref() const;

    PaintingSurface() = delete;
    ~PaintingSurface() = delete;

private:
    struct Impl;

    static NonnullRefPtr<PaintingSurface> adopt_impl(IntSize, NonnullOwnPtr<Impl>, PixelRange = PixelRange::Standard);
    Impl& impl() const;
    Optional<bool> read_native_pixels(Bitmap&, IntPoint, ColorSpace const&) const;
    void read_host_pixels(Bitmap&, IntPoint, ColorSpace const&) const;
};

}

template<>
inline constexpr bool AllocatedWithCustomAllocator<Gfx::PaintingSurface> = true;
