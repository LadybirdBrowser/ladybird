/*
 * Copyright (c) 2024, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonObject.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/WebDriver/ElementReference.h>

namespace Web::WebDriver {

extern "C" {
// Defined in Bindings/Rust/src/webdriver/element_references.rs.
DOM::Node* web_webdriver_get_known_element(Optional<Error>&, HTML::BrowsingContext const&, ReadonlyBytes reference);
}

// https://w3c.github.io/webdriver/#dfn-web-element-identifier
static auto const& web_element_identifier = *new String("element-6066-11e4-a52e-4f735466cecf"_string);

// https://w3c.github.io/webdriver/#dfn-represents-a-web-element
bool represents_a_web_element(JsonValue const& value)
{
    // An ECMAScript Object represents a web element if it has a web element identifier own property.
    if (!value.is_object())
        return false;

    return value.as_object().has(web_element_identifier);
}

String extract_web_element_reference(JsonObject const& object)
{
    return object.get_string(web_element_identifier).release_value();
}

// https://w3c.github.io/webdriver/#dfn-get-a-known-element
ErrorOr<GC::Ref<DOM::Element>, Error> get_known_element(HTML::BrowsingContext const& browsing_context, StringView reference)
{
    Optional<Error> error;
    if (auto* element = web_webdriver_get_known_element(error, browsing_context, reference.bytes()))
        return as<DOM::Element>(*element);
    return error.release_value();
}

CSSPixelRect bounding_client_rect(DOM::Element const& element)
{
    CSSPixelRect rect;
    DOM::RustFFI::rust_dom_element_bounding_client_rect(&element, &rect);
    return rect;
}

}
