/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <LibGC/Ptr.h>
#include <LibIPC/File.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/HTML/NavigationPopulationRequest.h>
#include <LibWebCommon/Page/SavedPage.h>

namespace Web {

// Writes the page to the file as soon as it has nothing left to run, which it is given until the limit to get to. A page
// that was saved stands still until it is discarded or let_saved_page_go_on() is called. Any other goes on by itself.
WEB_API void save_page(Page&, IPC::File, SavedPageKey const&, AK::Duration limit, Function<void(Optional<String> why_not_saved)> on_done);
WEB_API void let_saved_page_go_on(Page&);

// Does all that save_page() does but write a file, and lets the page go on.
WEB_API void try_to_save_page(Page&, AK::Duration limit, Function<void(Optional<String> why_not)> on_done);

// The browser process hears of it if the page can't be loaded.
GC::Ref<HTML::PendingDocument> load_document_of_saved_page(GC::Ref<HTML::NavigationParams>, HTML::NavigationSavedPage);

}
