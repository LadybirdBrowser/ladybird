/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/String.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/WebDriver/BiDi.h>
#include <LibWebCommon/WebDriver/Error.h>

namespace Web::WebDriver::BiDi {

// https://w3c.github.io/webdriver-bidi/#type-script-ResultOwnership
enum class ResultOwnership : u8 {
    Root,
    None,
};

ErrorOr<ResultOwnership, Error> parse_result_ownership(JsonValue const&);

// NB: The serialization options as the Rust bindings take them, in Bindings/Rust/src/webdriver/bidi.rs.
struct RemoteValueSerializationOptions {
    static RemoteValueSerializationOptions from(SerializationOptions const&);

    bool has_max_dom_depth;
    u64 max_dom_depth;
    bool has_max_object_depth;
    u64 max_object_depth;
    SerializationOptions::IncludeShadowTree include_shadow_tree;
};

// https://w3c.github.io/webdriver-bidi/#realm-id
String realm_id(HTML::EnvironmentSettingsObject&);

// The realm whose id is realm id, if the document of the given navigable has it.
HTML::EnvironmentSettingsObject* settings_with_realm_id(HTML::Navigable&, StringView realm_id);

// https://w3c.github.io/webdriver-bidi/#handle-object-map
void clear_handle_object_map(HTML::EnvironmentSettingsObject&);
// NB: The handles of a session that ended name nothing.
void clear_all_handle_object_maps();
bool remove_handle(HTML::EnvironmentSettingsObject&, StringView handle_id);

// https://w3c.github.io/webdriver-bidi/#serialize-as-a-remote-value
// NB: The serialization internal map is internal to the serialization, which takes a node and returns its remote value.
JsonValue serialize_node_as_a_remote_value(DOM::Node&, SerializationOptions const&, ResultOwnership, HTML::EnvironmentSettingsObject&);

// https://w3c.github.io/webdriver-bidi/#deserialize-shared-reference
ErrorOr<GC::Ref<DOM::Node>, Error> deserialize_shared_reference(JsonObject const& shared_reference, HTML::EnvironmentSettingsObject&);

}
