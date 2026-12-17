/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/JsonObject.h>
#include <AK/String.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/WebDriver/Error.h>

namespace Web::WebDriver::BiDi {

// https://w3c.github.io/webdriver-bidi/#realm-id
String realm_id(HTML::EnvironmentSettingsObject&);

// NB: The handles and realm ids of a session that ended name nothing, and its evaluations that await a promise fail.
void forget_all_realms();

// https://w3c.github.io/webdriver-bidi/#deserialize-shared-reference
ErrorOr<GC::Ref<DOM::Node>, Error> deserialize_shared_reference(JsonObject const& shared_reference, HTML::EnvironmentSettingsObject&);

}
