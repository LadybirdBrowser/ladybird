/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/String.h>
#include <UI/Qt/HubConnection.h>

namespace Ladybird {

// Asks the user for a packed extension, such as an .xpi file, and has the Hub check it and ask whether to install it.
void choose_extension_to_install();
// Asks the user whether to install the extension that the Hub checked, and gives the Hub the answer.
void show_extension_install_prompt(Hub::ExtensionInstallPrompt const&, Function<void(bool)>);
// Asks the user whether an extension gets the optional permissions that it requested, and gives the Hub the answer.
void show_extension_permission_prompt(Hub::ExtensionPermissionPrompt const&, Function<void(bool)>);
// Takes away the prompt of the request, whose answer the Hub no longer wants.
void close_extension_permission_prompt(u64 request_id);
void show_extension_notice(String const& title, String const& text);

}
