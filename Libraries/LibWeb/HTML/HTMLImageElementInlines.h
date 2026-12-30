/*
 * Copyright (c) 2018-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

// NB: The shell HTMLImageElement.h, which Rust/build.rs generates, ends by including this.

#include <AK/Utf16String.h>
#include <LibGC/Ptr.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/HTML/ResourceRequestSettings.h>

namespace Web::HTML {

// NB: libweb_rust keeps the state of an img element in the payload of the element, and runs its algorithms, see
//     Rust/src/html/html_image_element.rs and Rust/src/html/image.rs.

Utf16String image_current_src(HTMLImageElement const&);

ResourceRequestSettings image_request_settings(HTMLImageElement const&);

// Repaints the img elements that use the image map the area element `area` belongs to.
void repaint_images_associated_with_area(HTMLElement const& area);

// NB: libweb_rust calls these, see Rust/src/dom/hooks.rs.
double run_image_step(DOM::Node*, DOM::RustFFI::ImageStep, size_t string, double const* auto_width);

}
