/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

// NB: The shell HTMLIFrameElement.h, which Rust/build.rs generates, ends by including this.

#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Export.h>
#include <LibWebCommon/HTML/SandboxingFlagSet.h>
#include <LibWebCommon/ReferrerPolicy/ReferrerPolicy.h>

namespace Web::HTML {

// NB: libweb_rust keeps the state of an iframe element in the payload of the element, see Rust/src/html/iframe.rs.

// https://html.spec.whatwg.org/multipage/browsers.html#iframe-sandboxing-flag-set
inline SandboxingFlagSet iframe_sandboxing_flag_set(HTMLIFrameElement const& iframe)
{
    return static_cast<SandboxingFlagSet>(DOM::RustFFI::rust_html_iframe_element_sandboxing_flag_set(&iframe));
}

// NB: These are not inline, since code outside of LibWeb calls them, and LibWeb does not export the functions of
//     libweb_rust.

// https://fullscreen.spec.whatwg.org/#iframe-fullscreen-flag
WEB_API bool iframe_fullscreen_flag(HTMLIFrameElement const&);

// Sets the pending resource-timing start time of the iframe to null if it is for the navigation with the ID.
WEB_API void clear_pending_resource_timing_start_time(HTMLIFrameElement&, Utf16String const& navigation_id);

// https://html.spec.whatwg.org/multipage/browsers.html#determining-the-iframe-element-referrer-policy
ReferrerPolicy::ReferrerPolicy determine_iframe_element_referrer_policy(GC::Ptr<DOM::Element> embedder);

}
