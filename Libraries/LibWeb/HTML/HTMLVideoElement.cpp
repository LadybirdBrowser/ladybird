/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibGC/Heap.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibWeb/Compositor/CompositorRustFFI.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/AttributeNames.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/HTMLVideoElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/SharedResourceRequest.h>
#include <LibWeb/HTML/VideoTrackList.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/PictureInPicture/PictureInPictureController.h>
#include <LibWeb/PictureInPicture/PictureInPictureWindow.h>
#include <LibWeb/WebIDL/Promise.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/html_video_element.rs.
void web_rust_html_video_element_request_picture_in_picture(DOM::Node*, WebIDL::Promise*);

// Declared in Bindings/Rust/src/html/html_video_element.rs.
bool web_html_video_element_has_picture_in_picture_support(HTMLVideoElement*);
void web_html_video_element_enqueue_picture_in_picture_request(HTMLVideoElement*, WebIDL::Promise*);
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

CSS::SizeWithAspectRatio natural_video_element_size(HTMLVideoElement const& video)
{
    Layout::RustFFI::FfiNaturalSize natural_size {};
    Layout::RustFFI::rust_html_video_element_natural_size(&video, &natural_size);
    return natural_size_from(natural_size);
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

}

namespace Web::DOM::RustFFI {

static NonnullRefPtr<Fetch::Infrastructure::Request> create_poster_request(Document& document, URL::URL const& url)
{
    // https://html.spec.whatwg.org/multipage/media.html#attr-video-poster
    // 5. Let request be a new request whose URL is the resulting URL record, client is the element's node document's
    //    relevant settings object, destination is "image", initiator type is "video", credentials mode is "include",
    //    and whose use-URL-credentials flag is set.
    using Request = Fetch::Infrastructure::Request;
    auto request = Request::create();
    request->set_url(url);
    request->set_client(document.relevant_settings_object().address());
    request->set_destination(Request::Destination::Image);
    request->set_initiator_type(Request::InitiatorType::Video);
    request->set_credentials_mode(Request::CredentialsMode::Include);
    request->set_use_url_credentials(true);
    return request;
}

void* web_html_video_element_poster_request(Node* video, void const* raw_url)
{
    URL::URL url;
    url.set_from_rust(*static_cast<URL::FFI::RustUrl const*>(raw_url));
    auto request = create_poster_request(video->document(), url);
    return HTML::SharedResourceRequest::get_or_create(video->document(), *request).ptr();
}

void web_html_video_element_fetch_poster(Node* video, void* raw_poster_request, u64 fetch_id)
{
    auto& poster_request = *static_cast<HTML::SharedResourceRequest*>(raw_poster_request);
    auto steps_for = [&](ImageElementFetchEnd fetch_end) {
        // NB: The request may outlive the interest of the element in it, so its callbacks must not keep the element alive.
        return GC::create_function<void()>(GC::Heap::the(), GC::captures(GC::Weak { *video }, fetch_id, fetch_end), [](auto& weak_video, auto& fetch_id, auto& fetch_end) {
            if (weak_video)
                rust_html_video_element_poster_fetch_ended(weak_video.ptr().ptr(), fetch_id, fetch_end);
        });
    };
    // NB: The element delays the load event itself, for as long as it waits for this poster frame.
    using Request = HTML::SharedResourceRequest;
    (void)poster_request.add_removable_callbacks(steps_for(ImageElementFetchEnd::Loaded), steps_for(ImageElementFetchEnd::Failed), steps_for(ImageElementFetchEnd::Stopped), Request::ReadsPixels::No, Request::DelaysLoadEvent::No);

    if (poster_request.needs_fetching())
        poster_request.fetch_resource(create_poster_request(video->document(), poster_request.url()));
}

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

    auto presentation_time = HighResolutionTime::relative_high_resolution_time(presented_frame->presentation_time_in_seconds * 1000.0, HTML::relevant_settings_object(video));
    *metadata = {
        .presentation_time = max(0.0, presentation_time),
        .expected_display_time = now + video.document().page().client().rendering_frame_interval_in_milliseconds(),
        .width = presented_frame->width,
        .height = presented_frame->height,
        .media_time = presented_frame->media_time_in_seconds,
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
