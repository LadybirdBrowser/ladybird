/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <AK/RefCounted.h>
#include <AK/StringBuilder.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibGC/Heap.h>
#include <LibGC/Root.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/FetchRecord.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/NavigationParams.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/PageSnapshot.h>

namespace Web {

namespace {

// NB: Laid out as OutcomeOfWriting in Bindings/Rust/src/snapshot/page_file.rs.
enum class OutcomeOfWriting : u8 {
    Written,
    RefusedForNow,
    Refused,
};

}

extern "C" {

// Defined in Bindings/Rust/src/snapshot/leftovers.rs and page_file.rs.
using Append = void (*)(void* context, ReadonlyBytes);
void web_page_snapshot_collect_garbage();
OutcomeOfWriting web_page_snapshot_write(DOM::Document&, void** body, void* context, Append append_refusals);
void web_page_snapshot_free_body(void* body);
bool web_page_snapshot_write_file(void* body, FlatPtr file, u8 const* key, void* context, Append append_error);
bool web_page_snapshot_load(DOM::Document&, FlatPtr file, u8 const* key, void* context, Append append_error);

// Called by Bindings/Rust/src/page/unfinished_work.rs.
void web_page_for_each_unfinished_work(DOM::Document&, void* context, void (*callback)(void* context, ReadonlyBytes what, bool is_over_soon));

// Defined in Bindings/Rust/src/dom/document_loading.rs.
void web_dom_load_document_without_content(DOM::Document&);
}

static FlatPtr take_native_handle(IPC::File const& file)
{
#if defined(AK_OS_WINDOWS)
    return bit_cast<FlatPtr>(file.take_handle().release());
#else
    return static_cast<FlatPtr>(file.take_fd());
#endif
}

static void append_to_string(void* builder, ReadonlyBytes bytes)
{
    static_cast<StringBuilder*>(builder)->append(StringView { bytes });
}

static bool has_request_under_way(DOM::Document& document)
{
    auto is_under_way = [](Fetch::Infrastructure::FetchController const& controller) {
        return controller.control_block().is_ongoing() && !controller.has_nothing_to_stop();
    };
    for (auto& record : document.relevant_settings_object().fetch_group()) {
        if (auto controller = record.fetch_controller(); controller && is_under_way(*controller))
            return true;
    }
    return any_of(HTML::relevant_agent(document).fetch_controller_registry.controllers(), [&](auto const& controller) {
        return controller->task_destination().is_for_document(document) && is_under_way(*controller);
    });
}

static bool has_input_to_handle(Page& page)
{
    bool has_input = false;
    page.client().input_event_queue().for_each([&](QueuedInputEvent const& event) {
        has_input |= event.page_id == page.client().id();
    });
    return has_input;
}

void web_page_for_each_unfinished_work(DOM::Document& document, void* context, void (*callback)(void* context, ReadonlyBytes what, bool is_over_soon))
{
    auto over_soon = [&](bool is_under_way, StringView what) {
        if (is_under_way)
            callback(context, what.bytes(), true);
    };
    auto for_good = [&](bool is_there, StringView what) {
        if (is_there)
            callback(context, what.bytes(), false);
    };
    auto navigable = document.navigable();
    over_soon(!document.is_completely_loaded() || document.readiness() != HTML::DocumentReadyState::Complete || document.waits_for_saved_page(), "a document that is still loading"sv);
    over_soon(navigable && !navigable->ongoing_navigation().has<Empty>(), "a navigation that is under way"sv);
    over_soon(has_request_under_way(document), "a request that is under way"sv);

    for_good(document.content_type() != "text/html"_utf16_fly_string, "a document that is not HTML"sv);
    for_good(document.relevant_settings_object().owns_workers(), "a worker"sv);
    for_good(has_input_to_handle(document.page()), "input of the user that the page did not handle yet"sv);
    // NB: Nothing tells a page that is not there of what changes around it meanwhile.
    if (auto window = document.window()) {
        Array const events_of_changes_around_the_page {
            "deviceorientation"_utf16_fly_string,
            "deviceorientationabsolute"_utf16_fly_string,
            "devicemotion"_utf16_fly_string,
            "gamepadconnected"_utf16_fly_string,
            "gamepaddisconnected"_utf16_fly_string,
            "languagechange"_utf16_fly_string,
            "offline"_utf16_fly_string,
            "online"_utf16_fly_string,
            "orientationchange"_utf16_fly_string,
            "storage"_utf16_fly_string,
        };
        for (auto const& event : events_of_changes_around_the_page) {
            auto what = MUST(String::formatted("a listener for {} events", event));
            for_good(window->has_event_listener(event), what);
        }
    }
}

struct FileOfSavedPage {
    IPC::File file;
    SavedPageKey key;
};

// Each step has an event of its own, as what the documents hear runs script.
class PageSaver final : public RefCounted<PageSaver> {
public:
    static RefPtr<PageSaver>& current()
    {
        static NeverDestroyed<RefPtr<PageSaver>> saver;
        return *saver;
    }

    PageSaver(DOM::Document& document, Optional<FileOfSavedPage> file, AK::Duration limit, Function<void(Optional<String>)> on_done)
        : m_document(GC::make_root(document))
        , m_file(move(file))
        , m_deadline(MonotonicTime::now() + limit)
        , m_on_done(move(on_done))
    {
    }

    Page& page() const { return m_document->page(); }

    void start() { continue_after(AK::Duration::zero()); }

    void give_up(String why) { let_page_go_on(move(why)); }

private:
    static constexpr auto shortest_pause = AK::Duration::from_milliseconds(20);
    static constexpr auto longest_pause = AK::Duration::from_milliseconds(320);

    bool is_current() const { return current() == this; }

    // NB: current() keeps this for as long as the timer runs.
    void continue_after(AK::Duration pause)
    {
        m_timer = Core::Timer::create_single_shot(pause, [this] { NonnullRefPtr { *this }->freeze_once_settled(); });
        m_timer->start();
    }

    // Returns false once there is nothing left to do but to wait, or nothing at all.
    bool may_go_on()
    {
        if (!is_current())
            return false;
        if (page().has_been_discarded()) {
            current() = nullptr;
            return false;
        }
        if (!m_document->is_fully_active()) {
            let_page_go_on("a page that went to another document before it was saved"_string);
            return false;
        }
        if (page().has_settled())
            return true;
        if (MonotonicTime::now() >= m_deadline)
            let_page_go_on("script or a task that does not come to an end"_string);
        else
            continue_after(shortest_pause);
        return false;
    }

    void freeze_once_settled()
    {
        if (!may_go_on())
            return;
        page().begin_freezing();
        // NB: The documents may have started something when they heard of it, which events that are not dispatched yet belong to.
        Core::EventLoop::current().run_between_pumps([self = NonnullRefPtr { *this }] { self->write_once_settled(); });
    }

    void write_once_settled()
    {
        if (!may_go_on())
            return;
        // NB: A new style that no frame has shown yet can start a transition, and the page may wait for its end.
        m_document->update_layout(DOM::UpdateLayoutReason::PageSnapshot);
        // NB: Nothing that script can't reach any more, such as a worker, keeps the page from being saved. No script is on
        //     the stack between pumps.
        web_page_snapshot_collect_garbage();
        // NB: Layout can have started something, and script can have asked to hear of what this freed.
        if (!may_go_on())
            return;
        page().freeze();

        StringBuilder why_not;
        void* body = nullptr;
        auto outcome = web_page_snapshot_write(*m_document, &body, &why_not, append_to_string);
        if (outcome == OutcomeOfWriting::RefusedForNow && MonotonicTime::now() < m_deadline) {
            // NB: What the page waits for may never come, and each try can take as long as writing all of the page.
            page().begin_freezing();
            continue_after(min(m_pause_after_writing, max(m_deadline - MonotonicTime::now(), shortest_pause)));
            m_pause_after_writing = min(m_pause_after_writing + m_pause_after_writing, longest_pause);
            return;
        }
        if (outcome != OutcomeOfWriting::Written)
            return let_page_go_on(MUST(why_not.to_string()));
        if (!m_file.has_value()) {
            web_page_snapshot_free_body(body);
            return let_page_go_on({});
        }
        if (!web_page_snapshot_write_file(body, take_native_handle(m_file->file), m_file->key.data(), &why_not, append_to_string))
            return let_page_go_on(MUST(why_not.to_string()));
        current() = nullptr;
        m_on_done({});
    }

    // NB: The page hears that it goes on, which runs script, and none may run between pumps.
    void let_page_go_on(Optional<String> why_not_saved)
    {
        m_timer = nullptr;
        Core::deferred_invoke([self = NonnullRefPtr { *this }, why_not_saved = move(why_not_saved)] mutable {
            if (!self->is_current())
                return;
            // NB: That script can start to save the page again.
            current() = nullptr;
            if (self->page().has_been_discarded())
                return;
            self->m_on_done(move(why_not_saved));
            self->page().resume();
        });
    }

    GC::Root<DOM::Document> m_document;
    Optional<FileOfSavedPage> m_file;
    MonotonicTime m_deadline;
    Function<void(Optional<String>)> m_on_done;
    AK::Duration m_pause_after_writing { shortest_pause };
    RefPtr<Core::Timer> m_timer;
};

static void start_saving(Page& page, Optional<FileOfSavedPage> file, AK::Duration limit, Function<void(Optional<String>)> on_done)
{
    auto document = page.has_local_traversable() ? page.local_traversable()->active_document() : nullptr;
    if (!document)
        return on_done("the process does not have the document of the tab"_string);
    if (PageSaver::current())
        return on_done("another page is being saved"_string);
    if (page.is_frozen())
        return on_done("the page is frozen already"_string);
    auto saver = adopt_ref(*new PageSaver(*document, move(file), limit, move(on_done)));
    PageSaver::current() = saver;
    saver->start();
}

void save_page(Page& page, IPC::File file, SavedPageKey const& key, AK::Duration limit, Function<void(Optional<String> why_not_saved)> on_done)
{
    start_saving(page, FileOfSavedPage { move(file), key }, limit, move(on_done));
}

void try_to_save_page(Page& page, AK::Duration limit, Function<void(Optional<String> why_not)> on_done)
{
    start_saving(page, {}, limit, move(on_done));
}

void let_saved_page_go_on(Page& page)
{
    if (auto saver = PageSaver::current(); saver && &saver->page() == &page)
        return saver->give_up("the browser did not wait for it any longer"_string);
    page.resume();
}

class SavedPageLoader final : public RefCounted<SavedPageLoader> {
public:
    SavedPageLoader(DOM::Document& document, HTML::NavigationSavedPage saved_page)
        : m_document(GC::make_root(document))
        , m_saved_page(move(saved_page))
    {
    }

    void load_once_settled()
    {
        NonnullRefPtr protector { *this };
        m_timer = nullptr;
        // NB: The browser loads the page from its URL if the user comes back after going elsewhere before this.
        if (!m_document->is_fully_active())
            return;
        auto& page = m_document->page();
        if (!page.has_settled()) {
            m_timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(1), [self = NonnullRefPtr { *this }] { self->load_once_settled(); });
            m_timer->start();
            return;
        }

        page.freeze();
        StringBuilder error;
        if (!web_page_snapshot_load(*m_document, take_native_handle(m_saved_page.file), m_saved_page.key.data(), &error, append_to_string))
            page.client().page_could_not_load_saved_page(MUST(error.to_string()));
        page.resume();
        if (!m_document->is_fully_active())
            return;
        m_document->did_load_saved_page();
    }

private:
    GC::Root<DOM::Document> m_document;
    HTML::NavigationSavedPage m_saved_page;
    RefPtr<Core::Timer> m_timer;
};

GC::Ref<HTML::PendingDocument> load_document_of_saved_page(GC::Ref<HTML::NavigationParams> navigation_params, HTML::NavigationSavedPage saved_page)
{
    // NB: The content scripts of extensions ran in the page before it was saved, as far as they were to.
    navigation_params->initialization.content_scripts.clear();
    return HTML::PendingDocument::create(navigation_params, HTML::DocumentLoadingAlgorithm::HTML, "text/html"_utf16_fly_string, GC::create_function(GC::Heap::the(), GC::captures(move(saved_page)), [](auto& saved_page, GC::Ref<DOM::Document> document, HTML::NavigationParams const&) {
        document->set_url(saved_page.url);
        document->load_saved_page_once_loaded(GC::create_function(GC::Heap::the(), GC::captures(document, move(saved_page)), [](auto& document, auto& saved_page) {
            make_ref_counted<SavedPageLoader>(*document, move(saved_page))->load_once_settled();
        }));
        web_dom_load_document_without_content(document);
    }));
}

}
