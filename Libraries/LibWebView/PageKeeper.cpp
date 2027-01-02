/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Random.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/Promise.h>
#include <LibCore/StandardPaths.h>
#include <LibFileSystem/FileSystem.h>
#include <LibWebCommon/Fetch/Infrastructure/URL.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalBrowsingContextGroup.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/PageKeeper.h>
#include <LibWebView/PageSnapshotList.h>
#include <LibWebView/SavedPage.h>
#include <LibWebView/ServiceWorkerRegistry.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace WebView {

PageKeeper::PageKeeper(ViewImplementation& view)
    : m_view(view)
{
}

PageKeeper::~PageKeeper() = default;

static StringView reason_of(DiscardBlockers blocker)
{
    switch (blocker) {
    case DiscardBlockers::NotATab:
        return "it is not in a tab"sv;
    case DiscardBlockers::NotRestorable:
        return "the tab has a dialog, is going to another page or closes, or another tab can reach it"sv;
    case DiscardBlockers::Pinned:
        return "the tab is pinned"sv;
    case DiscardBlockers::Loading:
        return "the page is still loading"sv;
    case DiscardBlockers::Crashed:
        return "the page has crashed"sv;
    case DiscardBlockers::PlayingAudio:
    case DiscardBlockers::RecentlyPlayedAudio:
        return "the page plays sound, or did a moment ago"sv;
    case DiscardBlockers::CapturingAudio:
        return "the page uses the microphone"sv;
    case DiscardBlockers::CapturingVideo:
        return "the page uses the camera"sv;
    case DiscardBlockers::UsingLocation:
        return "the page follows the location of the user"sv;
    case DiscardBlockers::SharingDisplay:
        return "the page records the screen"sv;
    case DiscardBlockers::OwnsAView:
        return "the page has a window of its own, such as Picture-in-Picture"sv;
    case DiscardBlockers::DevToolsConnected:
        return "the developer tools are open"sv;
    case DiscardBlockers::AwaitingPermissionPrompt:
        return "the page waits for an answer to a permission prompt"sv;
    default:
        return "the tab has to stay loaded"sv;
    }
}

Optional<String> PageKeeper::why_page_cannot_be_saved() const
{
    if (m_view.is_private() == IsPrivate::Yes)
        return "nothing of a private window is written to a file"_string;

    // NB: The user can be looking at the tab, and the process of the page knows whether it can save what they typed.
    constexpr auto blockers_to_ignore = DiscardBlockers::Visible | DiscardBlockers::CurrentTabOfWindow | DiscardBlockers::UserEdits;
    auto blockers = to_underlying(m_view.discard_blockers(ViewImplementation::DiscardReason::Extension, MonotonicTime::now()) & ~blockers_to_ignore);
    Vector<StringView> reasons;
    for (; blockers != 0; blockers &= blockers - 1)
        reasons.append(reason_of(static_cast<DiscardBlockers>(blockers & -blockers)));
    if (!reasons.is_empty())
        return MUST(String::join('\n', reasons));

    size_t number_of_pages = 0;
    m_view.traversable().for_each_hosting_page([&](auto const&) { ++number_of_pages; });
    if (number_of_pages != 1)
        return "a frame is in another process"_string;

    size_t number_of_pages_in_process = 0;
    m_view.page().client().for_each_page([&](auto const&) {
        ++number_of_pages_in_process;
        return IterationDecision::Continue;
    });
    if (number_of_pages_in_process != 1)
        return "another tab is in the process of the page"_string;

    auto const& document = m_view.traversable().active_document();
    if (document.browsing_context().group()->browsing_context_set().size() != 1)
        return "another tab can reach the page"_string;
    if (document.is_the_browsers_own())
        return "the document is the browser's own"_string;
    if (!document.response_headers())
        return "the response of the document is not known"_string;
    // NB: The origin of a document from any other URL does not follow from that URL.
    if (auto const& scheme = document.creation_url().scheme(); scheme != "file"sv && !Web::Fetch::Infrastructure::is_http_or_https_scheme(scheme))
        return "the document is not from a file or a server"_string;
    if (ServiceWorkerRegistry::active_service_worker_of_client(document.relevant_global_object().relevant_settings_object().id()).has_value())
        return "a service worker controls the document"_string;
    return {};
}

Optional<String> PageKeeper::why_saved_page_cannot_be_unloaded(ReadonlySpan<Web::HTML::CrossProcessId> saved_document_ids) const
{
    if (m_view.traversable().active_document_ids().span() != saved_document_ids)
        return "the tab went on to another document"_string;
    // NB: These can wait for the page, which does nothing while it is frozen. Without it, they would never end.
    if (m_view.traversable().has_pending_history_steps())
        return "the history of the tab changed while the page was saved"_string;
    return why_page_cannot_be_saved();
}

struct WriterAndReader {
    NonnullOwnPtr<Core::File> writer;
    NonnullOwnPtr<Core::File> reader;
};

static ErrorOr<WriterAndReader> create_file_without_a_name()
{
    auto [writer, path] = TRY(Core::File::create_temporary(Core::StandardPaths::tempfile_directory(), "ladybird-page-"sv, {}, Core::File::OpenMode::Write));
    auto reader = Core::File::open(path, Core::File::OpenMode::Read);
    TRY(FileSystem::remove(path, FileSystem::RecursionMode::Disallowed));
    return WriterAndReader { move(writer), TRY(move(reader)) };
}

// What the page is in the middle of, such as a request, is mostly over by then.
static constexpr auto time_to_come_to_rest = AK::Duration::from_seconds(2);
// NB: A process that runs script without an end hears of nothing until then, and writing a page takes its time, too.
static constexpr auto time_to_answer = time_to_come_to_rest + AK::Duration::from_seconds(10);

void PageKeeper::save(GiveWrongKeyForTesting give_wrong_key, Function<void(Optional<String> why_not_saved)> on_done)
{
    m_page_is_from_snapshot_list = false;
    m_is_saving = true;
    on_done = [this, on_done = move(on_done)](Optional<String> why_not_saved) {
        m_is_saving = false;
        on_done(move(why_not_saved));
    };
    m_view.run_after_queued_history_steps([this, give_wrong_key, on_done = move(on_done)] mutable {
        if (auto why = why_page_cannot_be_saved(); why.has_value())
            return on_done(why);
        auto file = create_file_without_a_name();
        if (file.is_error())
            return on_done(MUST(String::formatted("there is no file for the page: {}", file.error())));

        Web::SavedPageKey key;
        fill_with_random(key);
        NonnullRefPtr page = m_view.page();
        auto on_answer = [this, page, file = move(file.value().reader), key, give_wrong_key, document_ids = m_view.traversable().active_document_ids(), on_done = move(on_done)](IPC::ReplyOr<Optional<String>> why_not_saved) mutable {
            if (why_not_saved.is_error()) {
                if (why_not_saved.error() != IPC::ReplyError::TimedOut) {
                    m_is_saving = false;
                    return;
                }
                page->async_resume_saved_page();
                return on_done("the process of the page did not answer in time"_string);
            }
            if (why_not_saved.value().has_value())
                return on_done(why_not_saved.release_value());

            // NB: The connection that the reply came from is on the stack, and ends with the page.
            Core::deferred_invoke([view = m_view.make_weak_ptr(), this, page = move(page), file = move(file), key, give_wrong_key, document_ids = move(document_ids), on_done = move(on_done)] mutable {
                if (!view)
                    return;
                auto why = why_saved_page_cannot_be_unloaded(document_ids);
                if (why.has_value()) {
                    page->async_resume_saved_page();
                    return on_done(why);
                }

                if (give_wrong_key == GiveWrongKeyForTesting::Yes)
                    ++key[0];
                // NB: The page can have gone to another entry of its history until it was frozen.
                auto const& entry = *m_view.traversable().active_session_history_entry();
                auto const& document = m_view.traversable().active_document();
                m_page = adopt_ref(*new SavedPage(entry.navigation_api_id, document.creation_url(), document.response_status(), *document.response_headers(), move(file), key));
                on_done({});
            });
        };
        page->async_save_page(IPC::File::adopt_file(move(file.value().writer)), key, time_to_come_to_rest, m_requests.track(move(on_answer), time_to_answer));
    });
}

void PageKeeper::let_page_go_on()
{
    m_page = nullptr;
    m_view.page().async_resume_saved_page();
}

void PageKeeper::add_page_to_snapshot_list(Function<void(Optional<String> why_not_added)> on_done)
{
    save(GiveWrongKeyForTesting::No, [this, on_done = move(on_done)](Optional<String> why_not_saved) {
        if (why_not_saved.has_value())
            return on_done(why_not_saved);
        NonnullRefPtr page = exchange(m_page, nullptr).release_nonnull();
        m_view.page().async_resume_saved_page();
        if (auto result = PageSnapshotList::add(*page, m_view.traversable().active_session_history_entry()->url, m_view.title()); result.is_error())
            return on_done(MUST(String::formatted("its file can't be kept: {}", result.error())));
        on_done({});
    });
}

void PageKeeper::load_snapshot(NonnullRefPtr<SavedPage> page)
{
    m_page = move(page);
    m_page_is_from_snapshot_list = true;
}

void PageKeeper::could_not_load_page(String const& why)
{
    if (exchange(m_page_is_from_snapshot_list, false))
        Application::the().display_error_dialog(MUST(String::formatted("The snapshot could not be loaded, so this is the page from its server:\n{}", why)));
}

RefPtr<SavedPage> PageKeeper::page_of(Web::HTML::PendingSessionHistoryEntryDescriptor const& entry) const
{
    if (!m_page || !m_page->file)
        return {};
    auto is_of_entry = m_page->history_entry_id_or_url.visit(
        [&](Utf16String const& history_entry_id) { return history_entry_id == entry.navigation_api_id; },
        [&](URL::URL const& url) { return url == entry.url; });
    return is_of_entry ? m_page : nullptr;
}

void PageKeeper::did_change_active_document()
{
    m_page = nullptr;
}

}
