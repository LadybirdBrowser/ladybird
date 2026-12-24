/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibGC/Heap.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibImageDecoderClient/Client.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/AttributeNames.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/HTMLVideoElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/VideoTrackList.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/PictureInPicture/PictureInPictureController.h>
#include <LibWeb/PictureInPicture/PictureInPictureWindow.h>
#include <LibWeb/Platform/ImageCodecPlugin.h>
#include <LibWeb/WebIDL/Promise.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/html_video_element.rs.
void web_rust_html_video_element_request_picture_in_picture(DOM::Node*, WebIDL::Promise*);
void web_rust_html_video_element_process_response(DOM::Node*, Fetch::Infrastructure::ResponseView*, size_t poster_url);

// Declared in Bindings/Rust/src/html/html_video_element.rs.
bool web_html_video_element_has_picture_in_picture_support(HTMLVideoElement*);
void web_html_video_element_enqueue_picture_in_picture_request(HTMLVideoElement*, WebIDL::Promise*);
Fetch::Infrastructure::FetchController* web_html_video_element_fetch_poster_frame(HTMLVideoElement*, Fetch::Infrastructure::Request*);
void web_html_video_element_decode_poster_frame(HTMLVideoElement*, u8 const* image_data, size_t image_data_length, size_t poster_url);
}

void set_intrinsic_video_dimensions(HTMLVideoElement& video, Gfx::Size<u32> dimensions)
{
    DOM::RustFFI::rust_html_video_element_set_intrinsic_video_dimensions(&video, dimensions.width(), dimensions.height());
}

u32 video_width(HTMLVideoElement const& video)
{
    return DOM::RustFFI::rust_html_video_element_width(&video);
}

u32 video_height(HTMLVideoElement const& video)
{
    return DOM::RustFFI::rust_html_video_element_height(&video);
}

Optional<Gfx::Size<u32>> natural_video_media_size(HTMLVideoElement const& video)
{
    u32 width = 0;
    u32 height = 0;
    if (!DOM::RustFFI::rust_html_video_element_natural_media_size(&video, &width, &height))
        return {};
    return Gfx::Size<u32> { width, height };
}

Optional<CSSPixelSize> natural_video_element_size(HTMLVideoElement const& video)
{
    CSSPixelSize size;
    if (!DOM::RustFFI::rust_html_video_element_natural_element_size(&video, &size))
        return {};
    return size;
}

Gfx::DecodedImageFrame const* video_poster_frame(HTMLVideoElement const& video)
{
    return static_cast<Gfx::DecodedImageFrame const*>(DOM::RustFFI::rust_html_video_element_poster_frame(&video));
}

DOM::RustFFI::VideoRepresentation current_video_representation(HTMLVideoElement const& video)
{
    return DOM::RustFFI::rust_html_video_element_current_representation(&video);
}

void request_picture_in_picture(HTMLVideoElement& video, GC::Ref<WebIDL::Promise> promise)
{
    web_rust_html_video_element_request_picture_in_picture(&video, promise.ptr());
}

// NB: These are the checks of requestPictureInPicture() that come before the one for user activation.
bool can_enter_picture_in_picture(HTMLVideoElement const& video)
{
    return video.document().picture_in_picture_enabled()
        && media_ready_state(video) != MediaReadyState::HaveNothing
        && media_video_tracks(video)->length() != 0
        && !video.has_attribute(AttributeNames::disablepictureinpicture);
}

GC::Ptr<PictureInPicture::PictureInPictureWindow> picture_in_picture_window(HTMLVideoElement const& video)
{
    return static_cast<PictureInPicture::PictureInPictureWindow*>(DOM::RustFFI::rust_html_video_element_picture_in_picture_window(&video));
}

void set_picture_in_picture_window(HTMLVideoElement& video, PictureInPicture::PictureInPictureWindow& window)
{
    DOM::RustFFI::rust_html_video_element_set_picture_in_picture_window(&video, &window);
}

bool has_pending_picture_in_picture_promise(HTMLVideoElement const& video, WebIDL::Promise& promise)
{
    return DOM::RustFFI::rust_html_video_element_has_pending_picture_in_picture_promise(&video, &promise);
}

bool take_pending_picture_in_picture_promise(HTMLVideoElement& video, WebIDL::Promise& promise)
{
    return DOM::RustFFI::rust_html_video_element_take_pending_picture_in_picture_promise(&video, &promise);
}

GC::Ptr<HTMLVideoElement> video_visual_source(HTMLVideoElement const& video)
{
    return as_if<HTMLVideoElement>(DOM::RustFFI::rust_html_video_element_visual_source(&video));
}

void set_video_visual_source(HTMLVideoElement& video, HTMLVideoElement& source)
{
    DOM::RustFFI::rust_html_video_element_set_visual_source(&video, &source);
}

void for_each_visual_clone(HTMLVideoElement const& video, Function<void(HTMLVideoElement&)> const& callback)
{
    DOM::RustFFI::rust_html_video_element_for_each_visual_clone(&video, const_cast<Function<void(HTMLVideoElement&)>*>(&callback), [](void* callback, DOM::Node* clone) {
        (*static_cast<Function<void(HTMLVideoElement&)> const*>(callback))(as<HTMLVideoElement>(*clone));
    });
}

void clear_visual_clones(HTMLVideoElement& video)
{
    DOM::RustFFI::rust_html_video_element_clear_visual_clones(&video);
}

bool is_video_shown_elsewhere(HTMLVideoElement const& video)
{
    return DOM::RustFFI::rust_html_video_element_is_shown_elsewhere(&video);
}

bool has_video_frame_request_callbacks(HTMLVideoElement const& video)
{
    return DOM::RustFFI::rust_html_video_element_has_video_frame_request_callbacks(&video);
}

void run_the_video_frame_request_callbacks(HTMLVideoElement& video, double now)
{
    DOM::RustFFI::rust_html_video_element_run_the_video_frame_request_callbacks(&video, now);
}

bool web_html_video_element_has_picture_in_picture_support(HTMLVideoElement* video)
{
    return video->document().page().picture_in_picture_controller().has_picture_in_picture_support();
}

void web_html_video_element_enqueue_picture_in_picture_request(HTMLVideoElement* video, WebIDL::Promise* promise)
{
    video->document().page().picture_in_picture_controller().enqueue_request(*video, *promise);
}

// https://html.spec.whatwg.org/multipage/media.html#attr-video-poster
Fetch::Infrastructure::FetchController* web_html_video_element_fetch_poster_frame(HTMLVideoElement* video, Fetch::Infrastructure::Request* request)
{
    Fetch::Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { Fetch::Engine::BodyIntent::DeliverStreamToConsumerAgent };
    fetch_algorithms_input.process_response = GC::create_function(GC::Heap::the(), GC::captures(GC::Weak { *video }, request->url()), [](auto& weak_video, auto& poster_url, GC::Ref<Fetch::Infrastructure::ResponseView> response) {
        if (weak_video)
            web_rust_html_video_element_process_response(weak_video.ptr().ptr(), response.ptr(), Utf16String::from_utf8(poster_url.serialize()).into_raw());
    });

    return Fetch::Fetching::fetch(relevant_settings_object(*video), *request, Fetch::Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input))).ptr();
}

// https://html.spec.whatwg.org/multipage/media.html#attr-video-poster
void web_html_video_element_decode_poster_frame(HTMLVideoElement* video, u8 const* image_data, size_t image_data_length, size_t raw_poster_url)
{
    // 7. If an image is thus obtained, the poster frame is that image. Otherwise, there is no poster frame.
    (void)Platform::ImageCodecPlugin::the().decode_image(
        ImageDecoderClient::share_encoded_data({ image_data, image_data_length }),
        {},
        [weak_video = GC::Weak { *video }, poster_url = Utf16String::adopt_raw(raw_poster_url)](Platform::DecodedImage& image) -> ErrorOr<void> {
            if (!weak_video)
                return {};
            RefPtr<Gfx::Bitmap> bitmap;
            if (!image.frames.is_empty())
                bitmap = move(image.frames[0].bitmap);
            Gfx::DecodedImageFrame* poster_frame = nullptr;
            if (bitmap) {
                if (auto frame = Gfx::DecodedImageFrame::create(*bitmap); !frame.is_error())
                    poster_frame = new Gfx::DecodedImageFrame(frame.release_value());
            }
            DOM::RustFFI::rust_html_video_element_set_poster_frame(weak_video.ptr().ptr(), poster_frame);

            // https://w3c.github.io/paint-timing/#sec-modifications-dom
            // When an Element element's associated image request has become completely available, run the
            // algorithm to process an image that finished loading passing in element and its associated image
            // request as inputs.
            if (bitmap)
                web_rust_paint_timing_process_an_image_that_finished_loading(*weak_video, Utf16String { poster_url }.into_raw(), nullptr, true, bitmap->width(), bitmap->height());
            return {};
        },
        [weak_video = GC::Weak { *video }](auto&) {
            if (weak_video)
                DOM::RustFFI::rust_html_video_element_set_poster_frame(weak_video.ptr().ptr(), nullptr);
        });
}

}

namespace Web::DOM::RustFFI {

u32 web_dom_document_increment_video_frame_request_callback_identifier(Node* document)
{
    return as<Document>(*document).increment_video_frame_request_callback_identifier();
}

u64 web_html_video_element_presented_frame_count(Node* video)
{
    return HTML::video_frame_counts(as<HTML::HTMLVideoElement>(*video)).presented;
}

// https://wicg.github.io/video-rvfc/#dictdef-videoframecallbackmetadata
bool web_html_video_element_hold_latest_presented_frame(Node* node, double now, VideoFrameCallbackMetadata* metadata)
{
    auto& video = as<HTML::HTMLVideoElement>(*node);
    auto presented_frame = HTML::hold_presented_video_frame_for_callbacks(video);
    if (!presented_frame.has_value())
        return false;

    auto presentation_time = HighResolutionTime::relative_high_resolution_time(presented_frame->presentation_time.to_seconds_f64() * 1000.0, HTML::relevant_settings_object(video));
    *metadata = {
        .presentation_time = max(0.0, presentation_time),
        .expected_display_time = now + video.document().page().client().rendering_frame_interval_in_milliseconds(),
        .width = presented_frame->width,
        .height = presented_frame->height,
        .media_time = presented_frame->media_time.to_seconds_f64(),
        .presented_frames = presented_frame->presented_frames,
    };
    return true;
}

}

namespace Web::HTML {

// The current high resolution time of the relevant global object of a video element and its video frame counts since
// it last loaded, which getVideoPlaybackQuality() in html_video_element.rs makes its VideoPlaybackQuality of.
struct VideoPlaybackQualityValues {
    double current_time;
    u64 presented_frames;
    u64 dropped_frames;
};
static_assert(offsetof(VideoPlaybackQualityValues, presented_frames) == 8 && sizeof(VideoPlaybackQualityValues) == 24);

extern "C" {
// Called by Bindings/Rust/src/html/html_video_element.rs.
WEB_API VideoPlaybackQualityValues web_html_video_element_playback_quality_values(HTMLVideoElement*);
}

VideoPlaybackQualityValues web_html_video_element_playback_quality_values(HTMLVideoElement* video)
{
    auto frame_counts = video_frame_counts_since_last_load(*video);
    return {
        .current_time = HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*video)),
        .presented_frames = frame_counts.presented,
        .dropped_frames = frame_counts.dropped,
    };
}

}
