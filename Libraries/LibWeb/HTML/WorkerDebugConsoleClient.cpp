/*
 * Copyright (c) 2022, Ben Abraham <ben.d.abraham@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/WorkerDebugConsoleClient.h>

namespace Web::HTML {

// NB: Implemented in Libraries/LibWeb/Bindings/Rust/src/html/worker_debug_console_client.rs.
extern "C" void web_html_install_worker_debug_console_client(EnvironmentSettingsObject&);

void install_worker_debug_console_client(EnvironmentSettingsObject& settings)
{
    web_html_install_worker_debug_console_client(settings);
}

} // namespace Web::HTML
