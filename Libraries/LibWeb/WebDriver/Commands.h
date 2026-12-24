/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/JsonValue.h>
#include <AK/Optional.h>
#include <AK/StringView.h>
#include <LibGC/Function.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/WebDriver/Response.h>
#include <LibWebCommon/WebDriver/TimeoutsConfiguration.h>

namespace Web::WebDriver {

struct Command {
    StringView name;
    JsonValue const& parameters;
    // The URL variable that names an element or a shadow root, and the one that names what is asked of it.
    StringView reference;
    StringView property_name;
    TimeoutsConfiguration const& timeouts;
    bool strict_file_interactability { false };
};

// Selects the files, whose paths are the lines of the text, for the input element, and completes the command.
using SelectFiles = GC::Function<void(HTML::HTMLInputElement&, StringView paths)>;

// Runs a command that needs nothing of the process around the page, and completes it once.
WEB_API void run_command(HTML::BrowsingContext&, Command const&, GC::Ref<SelectFiles>, GC::Ref<GC::Function<void(Response)>> on_complete);

// Completes the script that the page runs for a command, if there is one.
WEB_API void page_did_open_dialog(Page&);

}
