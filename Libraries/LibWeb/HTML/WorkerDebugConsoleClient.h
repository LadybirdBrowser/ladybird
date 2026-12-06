/*
 * Copyright (c) 2022, Ben Abraham <ben.d.abraham@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

// NOTE: Temporary client to handle console messages from inside Workers
// NB: Gives the console of the realm of the settings object the client that prints to the debug output, which the
//     Rust bindings implement.
WEB_API void install_worker_debug_console_client(EnvironmentSettingsObject&);

} // namespace Web::HTML
