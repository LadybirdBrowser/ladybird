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

// NB: The handles and realm ids of a session that ended name nothing, and its evaluations that await a promise fail.
void forget_all_realms();

// https://w3c.github.io/webdriver-bidi/#serialize-as-a-remote-value
// NB: The serialization internal map is internal to the serialization, which takes a node and returns its remote value.
JsonValue serialize_node_as_a_remote_value(DOM::Node&, SerializationOptions const&, ResultOwnership, HTML::EnvironmentSettingsObject&);

// https://w3c.github.io/webdriver-bidi/#deserialize-shared-reference
ErrorOr<GC::Ref<DOM::Node>, Error> deserialize_shared_reference(JsonObject const& shared_reference, HTML::EnvironmentSettingsObject&);

}
