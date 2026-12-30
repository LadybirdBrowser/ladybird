/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/AttributeNames.h>
#include <LibWeb/HTML/HTMLVideoElement.h>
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

void request_picture_in_picture(HTMLVideoElement& video, GC::Ref<WebIDL::Promise> promise)
{
    web_rust_html_video_element_request_picture_in_picture(&video, promise.ptr());
}

// NB: These are the checks of requestPictureInPicture() that come before the one for user activation.
bool can_enter_picture_in_picture(HTMLVideoElement const& video)
{
    return video.document().picture_in_picture_enabled()
        && media_ready_state(video) != MediaReadyState::HaveNothing
        && web_rust_html_media_element_has_video_track(video)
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

void clear_visual_clones(HTMLVideoElement& video)
{
    DOM::RustFFI::rust_html_video_element_clear_visual_clones(&video);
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

u32 web_dom_document_increment_video_frame_request_callback_identifier(Node* document)
{
    return as<Document>(*document).increment_video_frame_request_callback_identifier();
}

}
