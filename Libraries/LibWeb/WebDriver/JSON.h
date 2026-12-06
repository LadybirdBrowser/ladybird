/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2024, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/JsonValue.h>
#include <AK/Utf16FlyString.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/WebDriver/Response.h>

namespace Web::WebDriver {

// NB: The JSON value that the Rust bindings build as they JSON clone a JS value, see JSON.cpp.
class JSONBuilder;

// NB: The steps that the Rust bindings run to JSON clone a JS value they keep, given the builder that they append the
//     result to and the slot for an error, which return false and fill the slot on an error.
using JSONCloneSteps = bool (*)(void* context, JSONBuilder&, Optional<Error>&);

// NB: A JSON value in preorder, as the Rust bindings take it, see JSON.cpp.
struct JSONNode;

// NB: The steps of the Rust bindings that C++ lends a JSON value to, as its nodes in preorder.
using JSONNodeSteps = void (*)(void* context, ReadonlySpan<JSONNode>);

// NB: Lends the JSON value to the steps of the Rust bindings.
void lend_json_nodes(JsonValue const&, void* context, JSONNodeSteps);

// NB: Lends the JSON value to the callback, which hands its nodes to the Rust bindings.
void lend_json_nodes(JsonValue const&, Function<void(ReadonlySpan<JSONNode>)> const&);

// NB: Runs the callback with a builder, which the Rust bindings append a JSON value to, and returns the value.
JsonValue build_json_value(Function<void(JSONBuilder&)> const&);

// https://w3c.github.io/webdriver/#dfn-json-clone
// NB: Runs the steps of the Rust bindings, which JSON clone a JS value, and returns the result.
Response json_clone(void* context, JSONCloneSteps);

// https://w3c.github.io/webdriver/#dfn-json-deserialize
// NB: Deserializes the arguments of a script, which the Rust bindings keep as JS values in the cell this returns.
WEB_API ErrorOr<GC::Ref<GC::Cell>, WebDriver::Error> json_deserialize_script_arguments(HTML::BrowsingContext const&, JsonArray const&);

// NB: A new CustomEvent of the type whose detail is the JSON deserialized detail.
WEB_API ErrorOr<GC::Ref<DOM::Event>, WebDriver::Error> json_deserialize_into_custom_event(HTML::BrowsingContext const&, Utf16FlyString const& type, JsonValue const& detail);

// https://w3c.github.io/webdriver/#dfn-get-element-property
// NB: Steps 5 to 7: the JSON clone of the property of the element, or null if it is undefined or getting it throws.
WEB_API Response get_element_property(HTML::BrowsingContext const&, DOM::Element&, String const& name);

}
