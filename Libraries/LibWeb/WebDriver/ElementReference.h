/*
 * Copyright (c) 2024, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/JsonObject.h>
#include <AK/String.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/PixelUnits.h>
#include <LibWebCommon/WebDriver/Error.h>

namespace Web::WebDriver {

WEB_API bool represents_a_web_element(JsonValue const&);
WEB_API String extract_web_element_reference(JsonObject const&);
WEB_API ErrorOr<GC::Ref<DOM::Element>, Error> get_known_element(HTML::BrowsingContext const&, StringView reference);

// NB: The rectangle getBoundingClientRect() answers for the element, for the WebDriver commands outside LibWeb, which
//     do not reach libweb_rust themselves.
WEB_API CSSPixelRect bounding_client_rect(DOM::Element const&);

}
