/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2026, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

// NB: The shell HTMLVideoElement.h, which Rust/build.rs generates, ends by including this.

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

u32 video_width(HTMLVideoElement const&);
u32 video_height(HTMLVideoElement const&);

Optional<Gfx::Size<u32>> natural_video_media_size(HTMLVideoElement const&);

void request_picture_in_picture(HTMLVideoElement&, GC::Ref<WebIDL::Promise>);
// Whether requestPictureInPicture() would enter Picture-in-Picture if it were given a user activation.
bool can_enter_picture_in_picture(HTMLVideoElement const&);

GC::Ptr<PictureInPicture::PictureInPictureWindow> picture_in_picture_window(HTMLVideoElement const&);
void set_picture_in_picture_window(HTMLVideoElement&, PictureInPicture::PictureInPictureWindow&);

bool has_pending_picture_in_picture_promise(HTMLVideoElement const&, WebIDL::Promise&);
bool take_pending_picture_in_picture_promise(HTMLVideoElement&, WebIDL::Promise&);

// Has no element show the frames of the video in place of its own anymore, such as in a Picture-in-Picture window.
void clear_visual_clones(HTMLVideoElement&);

void run_the_video_frame_request_callbacks(HTMLVideoElement&, double now);

}
