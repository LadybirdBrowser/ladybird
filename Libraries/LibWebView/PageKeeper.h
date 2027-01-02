/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/Span.h>
#include <AK/String.h>
#include <LibIPC/ReplyScope.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/SessionHistoryEntryDescriptor.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

namespace WebView {

enum class GiveWrongKeyForTesting : u8 {
    No,
    Yes,
};

// Has the page of a tab written to a file, and keeps it while the tab has no process, until the tab goes back to it.
class WEBVIEW_API PageKeeper {
    AK_ALLOC_WITH_KMALLOC;
    AK_MAKE_NONCOPYABLE(PageKeeper);
    AK_MAKE_NONMOVABLE(PageKeeper);

public:
    explicit PageKeeper(ViewImplementation&);
    ~PageKeeper();

    // The callback gets why the page was not saved, if so, and else has to unload the tab or let the page go on, which
    // stands still until then. It is not called if the process of the page ends before.
    void save(GiveWrongKeyForTesting, Function<void(Optional<String> why_not_saved)> on_done);
    void let_page_go_on();

    bool is_saving() const { return m_is_saving; }

    // The page goes on afterwards.
    void add_page_to_snapshot_list(Function<void(Optional<String> why_not_added)> on_done);
    // The page comes to the tab once that navigates to its URL.
    void load_snapshot(NonnullRefPtr<SavedPage>);
    void could_not_load_page(String const& why);

    RefPtr<SavedPage> const& saved_page() const { return m_page; }
    RefPtr<SavedPage> page_of(Web::HTML::PendingSessionHistoryEntryDescriptor const&) const;
    void did_change_active_document();

private:
    Optional<String> why_page_cannot_be_saved() const;
    Optional<String> why_saved_page_cannot_be_unloaded(ReadonlySpan<Web::HTML::CrossProcessId> saved_document_ids) const;

    ViewImplementation& m_view;
    RefPtr<SavedPage> m_page;
    bool m_page_is_from_snapshot_list { false };
    bool m_is_saving { false };
    IPC::ReplyScope m_requests;
};

}
