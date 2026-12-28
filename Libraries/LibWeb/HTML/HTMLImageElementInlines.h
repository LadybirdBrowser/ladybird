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

// The shared resource request of the current request of the img element, if it has one.
GC::Ptr<SharedResourceRequest> image_current_shared_resource_request(HTMLImageElement const&);

ResourceRequestSettings image_request_settings(HTMLImageElement const&);

// Repaints the img elements that use the image map the area element `area` belongs to.
void repaint_images_associated_with_area(HTMLElement const& area);

// NB: libweb_rust calls these, see Rust/src/dom/hooks.rs.
double run_image_step(DOM::Node*, DOM::RustFFI::ImageStep, size_t string, double const* auto_width);
size_t run_image_request_step(DOM::Node*, DOM::RustFFI::ImageRequestStep, void* cell, size_t string, double number, DOM::Node* document);

// Defined in Bindings/Rust/src/html/html_image_element.rs.
extern "C" u64 web_rust_html_image_queue_continuation(DOM::Node*, DOM::RustFFI::ImageContinuation, DOM::RustFFI::ImageContinuationState const*);
extern "C" bool web_rust_html_image_invoke_lazy_load_resumption_steps(void* steps);
extern "C" void web_rust_html_image_element_settle_decode(void* waiter, bool resumed);
// Defined in Bindings/Rust/src/html/decoded_image_data.rs.
extern "C" void web_rust_decoded_image_data_vector_natural_size(void* image_data, DOM::RustFFI::VectorNaturalSize*);
extern "C" void const* web_rust_decoded_image_data_render_at_scale(void* image_data, i32 css_width, i32 css_height, float raster_scale, u8 color_scheme, bool classifies_for_force_dark);

}
