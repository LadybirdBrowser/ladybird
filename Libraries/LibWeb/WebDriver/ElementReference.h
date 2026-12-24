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

// NB: The reference object of an element or a shadow root.
WEB_API ErrorOr<JsonObject, Error> node_reference_object(HTML::BrowsingContext const&, DOM::Node const&);
WEB_API bool represents_a_web_element(JsonValue const&);
WEB_API String extract_web_element_reference(JsonObject const&);
WEB_API ErrorOr<GC::Ref<DOM::Element>, Error> get_known_element(HTML::BrowsingContext const&, StringView reference);
WEB_API ErrorOr<GC::Ref<DOM::ShadowRoot>, Error> get_known_shadow_root(HTML::BrowsingContext const&, StringView reference);

WEB_API bool is_element_interactable(Web::HTML::BrowsingContext const&, Web::DOM::Element const&);
bool is_element_pointer_interactable(Web::HTML::BrowsingContext const&, Web::DOM::Element const&);
WEB_API bool is_element_keyboard_interactable(Web::DOM::Element const&);

WEB_API bool is_element_editable(Web::DOM::Element const&);
WEB_API bool is_element_mutable(Web::DOM::Element const&);
WEB_API bool is_element_mutable_form_control(Web::DOM::Element const&);
WEB_API bool is_element_non_typeable_form_control(Web::DOM::Element const&);

WEB_API bool is_element_in_view(ReadonlySpan<GC::Ref<Web::DOM::Element>> paint_tree, Web::DOM::Element&);
WEB_API bool is_element_obscured(ReadonlySpan<GC::Ref<Web::DOM::Element>> paint_tree, Web::DOM::Element&);
WEB_API GC::RootVector<GC::Ref<Web::DOM::Element>> pointer_interactable_tree(Web::HTML::BrowsingContext&, Web::DOM::Element&);

WEB_API String element_rendered_text(DOM::Node&);

ErrorOr<CSSPixelPoint, WebDriver::Error> in_view_center_point(DOM::Element const& element);
// NB: The rectangle getBoundingClientRect() answers for the element, for the WebDriver commands outside LibWeb, which
//     do not reach libweb_rust themselves.
WEB_API CSSPixelRect bounding_client_rect(DOM::Element const& element);

}
