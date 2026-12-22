/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/JsonValue.h>
#include <AK/String.h>
#include <LibCompositing/Types.h>
#include <LibGC/Forward.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/WebDriver/BiDi.h>
#include <LibWebCommon/WebDriver/Response.h>
#include <WebContent/Forward.h>

namespace WebContent {

// https://w3c.github.io/webdriver-bidi/#commands
// NB: Runs a command of a BiDi session against a navigable this page hosts, which the browser process names.
void run_webdriver_bidi_command(PageClient&, Web::HTML::CrossProcessId navigable_id, String const& method, JsonValue params, Optional<Compositing::ScreenshotRequestId>, GC::Ref<GC::Function<void(Web::WebDriver::Response)>> on_complete);

void set_webdriver_bidi_session_state(ConnectionFromClient&, Web::WebDriver::BiDiSessionState);

}
