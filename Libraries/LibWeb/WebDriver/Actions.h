/*
 * Copyright (c) 2024, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/JsonValue.h>
#include <AK/StringView.h>
#include <LibGC/Function.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/WebDriver/Error.h>
#include <LibWebCommon/WebDriver/Response.h>

namespace Web::WebDriver {

using OnActionsComplete = GC::Ref<GC::Function<void(Web::WebDriver::Response)>>;

// NB: Steps 3 to 6 of https://w3c.github.io/webdriver/#perform-actions.
WEB_API void perform_actions(HTML::BrowsingContext&, JsonValue const& parameters, OnActionsComplete);

// NB: Steps 3 to 8 of https://w3c.github.io/webdriver/#release-actions.
WEB_API void release_actions(HTML::BrowsingContext&, OnActionsComplete);

// NB: Step 8 of https://w3c.github.io/webdriver/#dfn-element-click for an element that is no option element.
WEB_API void click_element(HTML::BrowsingContext&, DOM::Element&, OnActionsComplete);

// NB: Steps 9 to 14 of https://w3c.github.io/webdriver/#dfn-element-send-keys.
WEB_API void type_text(HTML::BrowsingContext&, StringView text, OnActionsComplete);

// Private command-boundary snapshots contain sources and cancellation records, never live action queue tokens.
WEB_API JsonValue serialize_input_state(Page&);
WEB_API ErrorOr<void, Error> restore_input_state(Page&, JsonValue const&);

// Forgets the input state of the page and the actions that have not finished.
WEB_API void reset_input(Page&);

}

namespace Web::WebDriver::BiDi {

// https://w3c.github.io/webdriver-bidi/#command-input-performActions
WEB_API void perform_actions(HTML::Navigable&, JsonValue const& parameters, OnActionsComplete);

// https://w3c.github.io/webdriver-bidi/#command-input-releaseActions
WEB_API void release_actions(HTML::Navigable&, OnActionsComplete);

}
