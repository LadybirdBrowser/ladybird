/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/OwnPtr.h>
#include <AK/RefCounted.h>
#include <AK/Utf16String.h>
#include <LibCore/File.h>
#include <LibHTTP/HeaderList.h>
#include <LibURL/URL.h>
#include <LibWebCommon/HTML/NavigationPopulationRequest.h>

namespace WebView {

// A page that was saved to a file, with what the Hub knew of its document. The page gets its rights from that when it
// comes back, and none from its file, which a renderer wrote.
// NB: Shared, since navigation params can be copied, and a file can't.
struct SavedPage final : public RefCounted<SavedPage> {
    // A page from the list of snapshots has no history entry yet, only the URL of the one it was saved in.
    using HistoryEntryIdOrURL = Variant<Utf16String, URL::URL>;

    SavedPage(HistoryEntryIdOrURL history_entry_id_or_url, URL::URL creation_url, u16 response_status, NonnullRefPtr<HTTP::HeaderList const> response_headers, NonnullOwnPtr<Core::File> file, Web::SavedPageKey key)
        : history_entry_id_or_url(move(history_entry_id_or_url))
        , creation_url(move(creation_url))
        , response_status(response_status)
        , response_headers(move(response_headers))
        , file(move(file))
        , key(key)
    {
    }

    Web::HTML::NavigationSavedPage give_to_renderer(URL::URL url)
    {
        return { .url = move(url), .file = IPC::File::adopt_file(file.release_nonnull()), .key = key };
    }

    HistoryEntryIdOrURL history_entry_id_or_url;
    URL::URL creation_url;
    u16 response_status { 0 };
    NonnullRefPtr<HTTP::HeaderList const> response_headers;
    // Null once a renderer got it.
    OwnPtr<Core::File> file;
    Web::SavedPageKey key;
};

}
