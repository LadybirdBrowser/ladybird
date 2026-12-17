/*
 * Copyright (c) 2022, Tobias Christiansen <tobyase@serenityos.org>
 * Copyright (c) 2022, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/ParentNode.h>
#include <LibWeb/DOM/StaticNodeList.h>
#include <LibWeb/WebDriver/ElementLocationStrategies.h>

namespace Web::WebDriver {

extern "C" {

// Defined in Bindings/Rust/src/webdriver/element_location_strategies.rs.
bool web_webdriver_invoke_location_strategy(Optional<Error>&, LocationStrategy, DOM::Node& start_node, ReadonlyBytes selector, GC::RootVector<GC::Ref<DOM::Node>>& elements);

void web_webdriver_append_located_element(GC::RootVector<GC::Ref<DOM::Node>>&, DOM::Node&);
}

void web_webdriver_append_located_element(GC::RootVector<GC::Ref<DOM::Node>>& elements, DOM::Node& element)
{
    elements.append(element);
}

Optional<LocationStrategy> location_strategy_from_string(StringView type)
{
    if (type == "css selector"sv)
        return LocationStrategy::CssSelector;
    if (type == "link text"sv)
        return LocationStrategy::LinkText;
    if (type == "partial link text"sv)
        return LocationStrategy::PartialLinkText;
    if (type == "tag name"sv)
        return LocationStrategy::TagName;
    if (type == "xpath"sv)
        return LocationStrategy::XPath;
    return {};
}

ErrorOr<GC::Ref<DOM::NodeList>, Error> invoke_location_strategy(LocationStrategy type, DOM::ParentNode& start_node, String const& selector)
{
    Optional<Error> error;
    GC::RootVector<GC::Ref<DOM::Node>> elements;
    if (!web_webdriver_invoke_location_strategy(error, type, start_node, selector.bytes(), elements))
        return error.release_value();
    return DOM::StaticNodeList::create(move(elements));
}

}
