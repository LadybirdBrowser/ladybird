/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/JsonValue.h>
#include <AK/String.h>
#include <LibIPC/Reply.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/WebAuthentication/AuthenticatorMessages.h>
#include <LibWebView/Forward.h>

// The WebAuthn client's side of a ceremony, https://w3c.github.io/webauthn/, which must not be left to a renderer. The
// ceremonies, the authenticators and their credentials are in Rust (Libraries/LibWebView/Rust/src/passkeys). This
// gives them the documents, the views and the devices of the browser.
namespace WebView::Passkeys {

// NB: The reply can come later, when the user has answered an authenticator, and not at all when the page may not ask.
void make_credential(WebContentPage&, Web::HTML::CrossProcessId document_id, Web::WebAuthentication::MakeCredentialRequest const&, IPC::Reply<Web::WebAuthentication::MakeCredentialResult>);
void get_assertion(WebContentPage&, Web::HTML::CrossProcessId document_id, Web::WebAuthentication::GetAssertionRequest const&, IPC::Reply<Web::WebAuthentication::GetAssertionResult>);
void did_focus_field(WebContentPage&, Web::HTML::CrossProcessId document_id);
// Ends the requests of the page, and takes away what the user is being asked for them.
void page_did_close(WebContentPage&);

bool is_user_verifying_platform_authenticator_available(ViewImplementation const&);

// Runs a command of the WebAuthn WebDriver extension, https://w3c.github.io/webauthn/#sctn-automation, on the virtual
// authenticators of the view, and gives {"value": ...} or {"error": a WebDriver error code}.
String run_automation_command(u64 view_id, StringView command, StringView parameters);
WEBVIEW_API void remove_virtual_authenticators_of_view(u64 view_id);

// Lets the platform open what keeps the passkeys, which can ask the user, before the passkeys are read. The answer can
// come before the call returns.
void open_storage(Function<void()> on_done);
// The passkeys that the platform keeps, as the settings page takes them.
JsonValue passkeys_for_settings();
// Whether the passkey with this ID of the settings page is gone, from the platform too.
bool remove_passkey(StringView id);

}
