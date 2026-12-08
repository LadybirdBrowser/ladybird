/*
 * Copyright (c) 2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/RefPtr.h>
#include <Compositor/Forward.h>
#include <Compositor/VideoFrameView.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/ColorSpace.h>
#include <LibGfx/Forward.h>
#include <LibMediaCodecs/Color/CodingIndependentCodePoints.h>
#include <LibMediaCodecs/Subsampling.h>

class GrBackendTexture;
class GrDirectContext;
class SkImage;
class SkYUVAPixmaps;
enum SkYUVColorSpace : int;

template<typename T>
class sk_sp;

namespace Compositor {

SkYUVColorSpace skia_yuv_color_space(Media::CodingIndependentCodePoints);
// The colour space that the code points name, or the default one when they name none that can be made.
Gfx::ColorSpace color_space_of(Media::CodingIndependentCodePoints);

// Joins a luma plane and a plane of interleaved chroma, which the GPU samples where they are, into one image. A null
// alpha plane leaves the image opaque.
sk_sp<SkImage> sk_image_from_plane_textures(GrDirectContext&, GrBackendTexture const& luma, GrBackendTexture const& chroma, GrBackendTexture const* alpha, Gfx::IntSize, Media::Subsampling, Media::CodingIndependentCodePoints);

// Views the planes of the YUV data as Skia pixmaps. Samples deeper than 8 bits are copied and stretched to 16 bits.
SkYUVAPixmaps make_yuva_pixmaps(Gfx::YUVData const&);

// Lets decoders' surfaces be sampled. The Compositor only names the GPU that decoders output to when it can import their
// surfaces, so one that arrives otherwise is not drawn. Called before any client connects.
void allow_video_surface_import();

// Views a decoder's surface as a GPU image, sampling its planes where they already are instead of uploading a copy.
// Returns null for a surface whose layout is not one the platform decoder produces, or on a platform that cannot
// sample its surfaces yet.
// Given a second surface, its luma is sampled as the image's alpha.
sk_sp<SkImage> sk_image_from_video_surface(VideoFramePixelsView const& surface, Media::CodingIndependentCodePoints, Gfx::SkiaBackendContext&, VideoFramePixelsView const* attached_alpha_surface = nullptr);
// Views the luma of a decoder's surface, as it is stored, as the green of a GPU image. A platform that cannot sample a
// second surface's luma as alpha in the image above samples it from here instead, and the others return null.
sk_sp<SkImage> sk_image_of_video_surface_luma(VideoFramePixelsView const& surface, Gfx::SkiaBackendContext&);

// A surface's image stays valid for every frame decoded into the surface, but the decoder hands the surface over afresh
// with each one, which Skia has to be told before it next samples the image.
void video_surface_image_will_show_new_frame(SkImage&);

// Makes an image of the frame's pixels, on the GPU when there is a backend context, and in memory otherwise.
sk_sp<SkImage> sk_image_from_video_frame(VideoFrameView const&, RefPtr<Gfx::SkiaBackendContext> const&);

// Makes an image of the frame's pixels in memory, for a canvas that draws there. The CPU converts the frame where it can
// read it, and the GPU, when there is one, reads back a surface that only it can read.
sk_sp<SkImage> sk_image_in_memory_from_video_frame(VideoFrameView const&, RefPtr<Gfx::SkiaBackendContext> const&);

struct BitmapInColorSpace {
    NonnullRefPtr<Gfx::Bitmap const> bitmap;
    Gfx::ColorSpace color_space;
};

// Reads the frame's pixels into memory. A surface is drawn on the GPU and read back from there, since only the GPU
// can read some surfaces.
ErrorOr<BitmapInColorSpace> bitmap_from_video_frame(VideoFrameView const&, RefPtr<Gfx::SkiaBackendContext> const&);

}
