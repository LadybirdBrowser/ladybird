/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/String.h>
#include <LibURL/Forward.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebView/Forward.h>

namespace WebView::ExtensionIdentity {

void launch(Extension const&, WebContentPage&, Web::HTML::CrossProcessId, ExtensionAPIReply reply, Optional<ViewImplementation&> opener, String const& details);
bool intercept_navigation(CanonicalNavigable const&, URL::URL const&);
void view_did_become_visible(ViewImplementation&);
void view_will_close(ViewImplementation const&);
void page_did_close(WebContentPage&);
void document_did_go_away(WebContentPage const&, Web::HTML::CrossProcessId);
void cancel_for_extension(String const& uuid);

}
