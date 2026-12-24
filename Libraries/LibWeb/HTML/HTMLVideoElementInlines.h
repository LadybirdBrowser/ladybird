/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2026, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

// NB: The shell HTMLVideoElement.h, which Rust/build.rs generates, ends by including this.

#include <AK/Function.h>
#include <AK/Optional.h>
#include <LibGC/Ptr.h>
#include <LibGfx/Forward.h>
#include <LibGfx/Size.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/PixelUnits.h>

namespace Web::HTML {

// NB: libweb_rust keeps the state of a video element in the payload of the element, and runs its algorithms, see
//     Rust/src/html/html_video_element.rs.

void set_intrinsic_video_dimensions(HTMLVideoElement&, Gfx::Size<u32>);
u32 video_width(HTMLVideoElement const&);
u32 video_height(HTMLVideoElement const&);

Optional<Gfx::Size<u32>> natural_video_media_size(HTMLVideoElement const&);
Optional<CSSPixelSize> natural_video_element_size(HTMLVideoElement const&);

// The frame lives until the poster frame of the element changes.
Gfx::DecodedImageFrame const* video_poster_frame(HTMLVideoElement const&);

DOM::RustFFI::VideoRepresentation current_video_representation(HTMLVideoElement const&);

void request_picture_in_picture(HTMLVideoElement&, GC::Ref<WebIDL::Promise>);
// Whether requestPictureInPicture() would enter Picture-in-Picture if it were given a user activation.
bool can_enter_picture_in_picture(HTMLVideoElement const&);

GC::Ptr<PictureInPicture::PictureInPictureWindow> picture_in_picture_window(HTMLVideoElement const&);
void set_picture_in_picture_window(HTMLVideoElement&, PictureInPicture::PictureInPictureWindow&);

bool has_pending_picture_in_picture_promise(HTMLVideoElement const&, WebIDL::Promise&);
bool take_pending_picture_in_picture_promise(HTMLVideoElement&, WebIDL::Promise&);

// The element whose frames this element shows in place of its own, such as in a Picture-in-Picture window.
GC::Ptr<HTMLVideoElement> video_visual_source(HTMLVideoElement const&);
void set_video_visual_source(HTMLVideoElement&, HTMLVideoElement& source);
void for_each_visual_clone(HTMLVideoElement const&, Function<void(HTMLVideoElement&)> const&);
void clear_visual_clones(HTMLVideoElement&);
bool is_video_shown_elsewhere(HTMLVideoElement const&);

bool has_video_frame_request_callbacks(HTMLVideoElement const&);
void run_the_video_frame_request_callbacks(HTMLVideoElement&, double now);

}
