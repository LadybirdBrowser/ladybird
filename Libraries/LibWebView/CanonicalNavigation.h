/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullOwnPtr.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/Types.h>
#include <AK/Utf16String.h>
#include <AK/Variant.h>
#include <LibURL/URL.h>
#include <LibWebCommon/HTML/NavigationPopulationRequest.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalSessionHistoryEntry.h>
#include <LibWebView/FetchController.h>
#include <LibWebView/NavigationLoader.h>
#include <LibWebView/NavigationParamsCreation.h>
#include <LibWebView/WebContentPage.h>

namespace WebView {

inline Web::HTML::HistoryHandlingBehavior to_history_handling_behavior(Web::Bindings::NavigationHistoryBehavior history_handling)
{
    VERIFY(history_handling != Web::Bindings::NavigationHistoryBehavior::Auto);
    return history_handling == Web::Bindings::NavigationHistoryBehavior::Push ? Web::HTML::HistoryHandlingBehavior::Push : Web::HTML::HistoryHandlingBehavior::Replace;
}

// Whether the address bar shows the URL of a navigation while it's pending, over a page that can still draw.
enum class ShowPendingURL : u8 {
    No,
    Yes,
};

// A navigation to make again on reload: one the user stopped before its document was activated, or one a crash cut short.
struct NavigationToRetry {
    Web::HTML::PreparedNavigationDescriptor descriptor;
    // The source it was first made from, whose document can be gone by the time it is made again.
    Optional<WebContentPage::SourceOfNavigation> source {};
    StartedInBrowserUI started_in_browser_ui { StartedInBrowserUI::No };
    ShowPendingURL show_pending_url { ShowPendingURL::No };
};

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate
// One navigation, from its admission until its document is activated or it ends without one.
class CanonicalNavigation final : public RefCounted<CanonicalNavigation> {
    AK_ALLOC_WITH_KMALLOC;

public:
    // The worker is the page hosting the navigable's active document, or standing in for it; the host is the page to
    // host the new one.
    enum class RunsIn : u8 {
        Worker,
        Host,
    };

    // Step 22.
    struct EvaluatingJavaScriptURL {
        static constexpr auto runs_in = RunsIn::Host;
        Web::HTML::JavaScriptURLTarget target;
    };
    // Step 25, held while a navigation being finalized is to activate a document in another page.
    struct WaitingForWorker {
        Web::HTML::NavigationStartRequest start_request;
        Optional<WebContentPage::SourceOfNavigation> source;
        // The page holding the navigation, which hosted navigable's active document when it was admitted.
        NonnullRefPtr<WebContentPage> holding_page;
    };
    // Step 25.1.
    struct CheckingIfUnloadingIsCanceled {
        static constexpr auto runs_in = RunsIn::Worker;
        Web::HTML::NavigationStartRequest start_request;
        // The source document that the start request's fetch client names, if it names one.
        Optional<WebContentPage::SourceOfNavigation> source;
    };
    struct Populating {
        NonnullRefPtr<NavigationLoader> loader;
    };
    // The completion steps appended finalizing the navigation to the traversal queue.
    struct Finalizing {
        static constexpr auto runs_in = RunsIn::Host;
        RefPtr<NavigationLoader> loader;
    };
    using State = Variant<EvaluatingJavaScriptURL, WaitingForWorker, CheckingIfUnloadingIsCanceled, Populating, Finalizing>;

    struct Start {
        URL::URL url;
        Utf16String navigation_id;
        Optional<NavigationToRetry> retry {};
        u64 sequence_number { 0 };
        State state;
        RefPtr<WebContentPage> page {};
        RefPtr<CanonicalSessionHistoryEntry> history_entry {};
        StartedInBrowserUI started_in_browser_ui { StartedInBrowserUI::No };
    };
    static NonnullRefPtr<CanonicalNavigation> create(Start start)
    {
        return adopt_ref(*new CanonicalNavigation(move(start)));
    }

    URL::URL url;
    Utf16String navigation_id;
    // Kept from the start request, which population uses up. A javascript: URL has none.
    Optional<NavigationToRetry> retry {};
    u64 sequence_number { 0 };
    State state;
    // The page running the navigation's steps.
    RefPtr<WebContentPage> page {};
    // Navigate's historyEntry, whose document state holds the document populated for it.
    RefPtr<CanonicalSessionHistoryEntry> history_entry {};
    // How the populated document's entry is added to session history. A javascript: URL navigation has none: it
    // replaces the entry, with the user involvement its agent reports.
    struct HistoryChange {
        Web::HTML::HistoryHandlingBehavior history_handling;
        Web::HTML::UserNavigationInvolvement user_involvement;
    };
    Optional<HistoryChange> history_change {};
    // Held so that revoking the blob URL the navigation is to cannot take the entry away from it.
    BlobURLHandle blob_url;
    // Whether the user started the navigation in the browser's UI. Only the Hub sets it, when it begins a navigation
    // for the UI, never for one that a page's process asks for.
    StartedInBrowserUI started_in_browser_ui { StartedInBrowserUI::No };

    RefPtr<WebContentPage> worker() const;
    RefPtr<WebContentPage> host() const;
    RefPtr<NavigationLoader> loader() const;
    URL::URL const& current_url() const;
    bool is_finalizing() const { return state.has<Finalizing>(); }
    // AD-HOC: A later navigation doesn't end a javascript: URL's evaluation, only stopping or a form submission does
    //         (whatwg/html#12120).
    bool ends_when_superseded() const { return !is_finalizing() && !state.has<EvaluatingJavaScriptURL>(); }

private:
    explicit CanonicalNavigation(Start start)
        : url(move(start.url))
        , navigation_id(move(start.navigation_id))
        , retry(move(start.retry))
        , sequence_number(start.sequence_number)
        , state(move(start.state))
        , page(move(start.page))
        , history_entry(move(start.history_entry))
        , started_in_browser_ui(start.started_in_browser_ui)
    {
    }
};

WEBVIEW_API Web::HTML::PreparedNavigationDescriptor prepare_navigation_to_retry(Web::HTML::PreparedNavigationDescriptor);

}
