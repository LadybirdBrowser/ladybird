/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/OwnPtr.h>
#include <AK/RefPtr.h>
#include <AK/Span.h>
#include <AK/Time.h>
#include <Compositor/Forward.h>
#include <Compositor/VideoFrameView.h>
#include <LibCompositing/DisplayList/DisplayListResourceIds.h>
#include <LibCompositing/Forward.h>
#include <LibGfx/Forward.h>
#include <LibGfx/Rect.h>
#include <LibGfx/Size.h>
#include <LibMedia/VideoSinkHandle.h>

class SkImage;
class SkImageFilter;
class SkPath;
class SkTextBlob;

template<typename T>
class sk_sp;

namespace Compositing {

struct ReplayLayer;

}

namespace Compositor {

struct TextBlobCacheKey {
    u64 font_id { 0 };
    u32 scale_bits { 0 };
    Compositing::FontSmoothing font_smoothing {};
    bool uses_lcd_text { false };
    u64 glyph_hash { 0 };

    bool operator==(TextBlobCacheKey const&) const = default;
};

}

namespace AK {

template<>
struct Traits<Compositor::TextBlobCacheKey> : public DefaultTraits<Compositor::TextBlobCacheKey> {
    static unsigned hash(Compositor::TextBlobCacheKey const& key)
    {
        auto font_options = (static_cast<unsigned>(key.font_smoothing) << 1) | key.uses_lcd_text;
        return pair_int_hash(pair_int_hash(u64_hash(key.font_id ^ key.glyph_hash), key.scale_bits), font_options);
    }
};

}

namespace Compositor {

// The Skia images and text blobs that the player makes from the fonts and the image frames that one display list, or
// what else is painted, draws. They are kept until it stops drawing what they were made from.
class DisplayListRasterCache {
    AK_MAKE_NONCOPYABLE(DisplayListRasterCache);
    AK_MAKE_NONMOVABLE(DisplayListRasterCache);

public:
    DisplayListRasterCache();
    ~DisplayListRasterCache();

    // Drops everything made from these fonts, which are no longer drawn.
    void forget_fonts(ReadonlySpan<u64> font_ids);
    // Drops everything made from these image frames, which are no longer drawn.
    void forget_image_frames(ReadonlySpan<u64> image_frame_ids);
    // Drops every image, which is made again from its image frame or video frame when that is next drawn.
    void forget_images();
    // Drops the images made from the frames of every video sink but these, which are the ones still drawn.
    void keep_only_video_sinks(ReadonlySpan<u64> drawn_video_sink_handles);

    enum class ImageRendition {
        Primary,
        GainMap,
    };
    sk_sp<SkImage> image_for_image_frame(Gfx::DecodedImageFrame const&, Compositing::ImageFrameResourceId, RefPtr<Gfx::SkiaBackendContext> const&, ImageRendition = ImageRendition::Primary);
    // The image of the frame that the video sink shows. The image can be larger than the frame, whose visible size is
    // the part of it to draw.
    sk_sp<SkImage> image_for_video_sink(Media::VideoSinkHandle, RetainedVideoFrame const&, RefPtr<Gfx::SkiaBackendContext> const&, Gfx::IntSize& visible_size);
    sk_sp<SkTextBlob> text_blob(Gfx::FFI::FontFacts const&, Compositing::FontResourceId, float scale, ReadonlySpan<Compositing::DisplayListGlyph>, Compositing::FontSmoothing, bool uses_lcd_text = false);

    sk_sp<SkImageFilter> layer_image_filter(Compositing::ReplayLayer const&, Function<sk_sp<SkImageFilter>()> const& create);
    sk_sp<SkImageFilter> backdrop_image_filter(Compositing::ReplayLayer const&, Optional<Gfx::FloatRect> blur_edge, bool limited_to_region, Function<sk_sp<SkImageFilter>()> const& create);
    // Drops the filters of every layer but these, which are the ones whose effects the visual context tree of the
    // context holds.
    void keep_only_layer_filters(ReadonlySpan<u64> drawn_layer_filter_cache_keys);

    // The Skia path for a path that stays the same for as long as it has this identity. Keeping one Skia path lets
    // the caches that are keyed on it work.
    SkPath clip_path(u64 path_identity, Gfx::PathData const&);
    // Drops the Skia paths of every path but these, which are the ones that the clips of the visual context tree of
    // the context clip to.
    void keep_only_clip_paths(ReadonlySpan<u64> drawn_path_identities);

private:
    struct ImageFrameImage;
    struct VideoSinkImage;
    struct TextBlob;
    struct ClipPath;
    struct LayerImageFilterCache;
    LayerImageFilterCache& ensure_layer_image_filter_cache();

    OwnPtr<LayerImageFilterCache> m_layer_image_filter_cache;

    HashMap<u64, NonnullOwnPtr<ImageFrameImage>> m_image_frame_images;
    HashMap<u64, NonnullOwnPtr<VideoSinkImage>> m_video_sink_images;
    HashMap<TextBlobCacheKey, NonnullOwnPtr<TextBlob>> m_text_blobs;
    size_t m_text_blob_cache_bytes { 0 };
    MonotonicTime m_text_blob_cache_sweep_time { MonotonicTime::now() };
    HashMap<u64, NonnullOwnPtr<ClipPath>> m_clip_paths;
};

}
