/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/LexicalPath.h>
#include <AK/QuickSort.h>
#include <LibCore/EventLoop.h>
#include <LibGfx/SystemTheme.h>
#include <LibWebCommon/WebView/Utilities.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionBackgroundPage.h>
#include <LibWebView/ExtensionPorts.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionWebRequests.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/ProcessResponsiveness.h>
#include <LibWebView/WebContentPage.h>

namespace WebView {

// The view of a background page. It is no window that WebDriver or the user can see, and script cannot close it.
class BackgroundPageView final : public HeadlessWebView {
public:
    AK_ALLOC_WITH_KMALLOC;

    static ErrorOr<NonnullOwnPtr<BackgroundPageView>> create()
    {
        auto theme_path = LexicalPath::join(s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
        auto theme = TRY(Gfx::load_system_theme(theme_path.string()));
        auto view = adopt_own(*new BackgroundPageView(move(theme)));
        // NB: A hidden page has no rendering opportunities, so nothing paints it.
        TRY(view->initialize_tab(Web::HTML::VisibilityState::Hidden));
        return view;
    }

    // NB: The page has the theme of the browser's windows, so that it sees the color scheme that the user sees, as
    //     extensions pick the icons of their toolbar buttons by it.
    virtual Core::AnonymousBuffer system_theme() override
    {
        if (auto const& theme = Application::the().browser_system_theme(); theme.is_valid())
            return theme;
        return HeadlessWebView::system_theme();
    }

    // NB: The page reads the clipboard of the browser, which its writes reach too, rather than a copy in this view.
    virtual void read_clipboard_item(Function<void(Web::Clipboard::SystemClipboardItem)> on_read) const override
    {
        Application::the().read_clipboard_item(move(on_read));
    }

private:
    explicit BackgroundPageView(Core::AnonymousBuffer theme)
        : HeadlessWebView(move(theme), { 800, 600 })
    {
        m_is_extension_background_page = true;

        // NB: Nobody sees the page, or answers its dialogs, so they close at once.
        on_request_alert = [this](auto const&, auto const&) { alert_closed(); };
        on_request_confirm = [this](auto const&, auto const&) { confirm_closed(false); };
        on_request_prompt = [this](auto const&, auto const&, auto const&) { prompt_closed({}); };
        on_request_before_unload = [](auto const&, auto on_complete) { on_complete(true); };
    }
};

NonnullOwnPtr<ExtensionBackgroundPage> ExtensionBackgroundPage::create(Extension& extension, bool fires_startup)
{
    return adopt_own(*new ExtensionBackgroundPage(extension, fires_startup));
}

ExtensionBackgroundPage::ExtensionBackgroundPage(Extension& extension, bool fires_startup)
    : m_extension(extension)
    , m_fires_startup(fires_startup)
{
}

ExtensionBackgroundPage::~ExtensionBackgroundPage()
{
    did_stop_for_good("The extension unloaded"_string);
}

bool ExtensionBackgroundPage::is_shown_in(ViewImplementation const& view) const
{
    return m_view && m_view.ptr() == &view;
}

void ExtensionBackgroundPage::browser_system_theme_did_change()
{
    if (m_view)
        m_view->update_system_theme(m_view->system_theme());
}

void ExtensionBackgroundPage::when_loaded(Function<void(Optional<String>)> callback)
{
    // NB: A page that loaded and then stopped for good is not loaded any more.
    if (m_stopped_for_good_because.has_value()) {
        callback(m_stopped_for_good_because);
        return;
    }
    if (has_finished_loading()) {
        callback({});
        return;
    }
    if (m_load_failed_because.has_value()) {
        callback(m_load_failed_because);
        return;
    }
    m_on_load.append(move(callback));
}

void ExtensionBackgroundPage::did_stop_for_good(String reason)
{
    m_stopped_for_good_because = move(reason);
    for (auto& callback : exchange(m_on_load, {}))
        callback(m_stopped_for_good_because);
}

// NB: An extension whose background page is not persistent would have it started and stopped as events need it. Until
//     the browser can do that, it runs for as long as the extension is loaded, as a persistent one does.
void ExtensionBackgroundPage::start()
{
    auto const& url = m_extension.background_page_url();
    if (!m_extension.is_loaded() || !url.has_value() || m_view)
        return;

    auto view = BackgroundPageView::create();
    if (view.is_error()) {
        warnln("Unable to start the background page of the extension {}: {}", m_extension.id(), view.error());
        stop_holding_requests(StartFailed::Yes);
        did_stop_for_good(MUST(String::formatted("The background page could not start: {}", view.error())));
        return;
    }
    m_view = view.release_value();
    m_view->on_web_content_crashed = [weak_this = make_weak_ptr(), view_id = m_view->view_id()](auto) {
        // NB: The view is not destroyed while it reports the crash. It may report more than once, and only the view that
        //     still runs the page may restart it, not one that replaced it meanwhile.
        Core::deferred_invoke([weak_this, view_id] {
            if (weak_this && weak_this->m_view && weak_this->m_view->view_id() == view_id)
                weak_this->did_crash();
        });
    };
    // NB: A page that loaded and ran its scripts works, so only crashes that keep it from that count against it. The
    //     page may change its URL, or go to another page of its extension, as it loads, so any load of the extension's
    //     origin counts.
    m_load_finished_at = {};
    m_load_failed_because = {};
    m_started_document_id = {};
    m_start_has_ended = false;
    m_start_has_failed = false;
    m_holds_messages = true;
    ++m_start_serial;
    // NB: A watch for requests that waited before the view existed is kept, as it follows the view it now has.
    m_view->on_load_finish = [this](URL::URL const& loaded_url) {
        // NB: A page that stops its own load never fires DOMContentLoaded, so its messages wait no longer. Requests still
        //     do, as nothing tells whether it added its listeners.
        stop_holding_messages();
        auto const& background_page_url = m_extension.background_page_url();
        if (!background_page_url.has_value() || !loaded_url.origin().is_same_origin(background_page_url->origin())) {
            m_load_finished_at = {};
            m_load_failed_because = "The background page left the extension origin"_string;
            for (auto& callback : exchange(m_on_load, {}))
                callback(m_load_failed_because);
            return;
        }
        m_load_failed_because = {};
        m_restarts_after_crashes = 0;
        m_load_finished_at = MonotonicTime::now();
        fire_installed_once();
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/onStartup
        // NB: A page that starts again after a crash is in the same session of the browser, so it is not told again.
        if (m_fires_startup && deliver_event("runtime.onStartup"_string, "[]"_string))
            m_fires_startup = false;
        for (auto& callback : exchange(m_on_load, {}))
            callback({});
    };
    // NB: Placement gives the page the extension's process as it loads, since the page's origin is the extension's.
    m_view->load_from_browser_ui(*url);
}

Optional<Web::HTML::CrossProcessId> ExtensionBackgroundPage::active_document_id() const
{
    if (!m_view || !m_view->has_traversable())
        return {};
    auto const& document = m_view->traversable().active_document();
    auto host = document.host();
    if (!host || !host->is_open() || document.extension_uuid() != m_extension.uuid())
        return {};
    return document.id();
}

// Sends the event to the page, which added its listeners as its scripts ran, before its load finished. Returns whether
// the page is there to get it.
bool ExtensionBackgroundPage::deliver_event(String name, String arguments_json)
{
    auto document_id = active_document_id();
    if (!document_id.has_value())
        return false;
    m_view->traversable().active_document().host()->async_deliver_extension_event(*document_id, {}, 0, move(name), move(arguments_json));
    return true;
}

void ExtensionBackgroundPage::web_request_listeners_did_change(Web::HTML::CrossProcessId document_id)
{
    // NB: Only what the page has once its scripts ran counts, so that one that goes away or loads again keeps nothing
    //     less.
    if (m_started_document_id == document_id && active_document_id() == document_id)
        Application::extension_registry().record_blocking_web_request_listeners(m_extension, document_id);
}

// NB: As other browsers do, the page has started once its document fired DOMContentLoaded: its scripts ran and added
//     their listeners, and its frames and images, which may wait for the requests it holds, need not have loaded.
void ExtensionBackgroundPage::top_level_document_did_dispatch_dom_content_loaded(CanonicalNavigable const& navigable)
{
    if (!navigable.is_top_level_traversable() || !is_in(static_cast<CanonicalTraversable const&>(navigable)))
        return;
    start_did_end();
}

void ExtensionBackgroundPage::start_did_end()
{
    // NB: A page that went to another origin before it started never adds the listeners of the last session.
    m_start_has_ended = true;
    if (auto document_id = active_document_id(); document_id.has_value()) {
        m_started_document_id = document_id;
        Application::extension_registry().record_blocking_web_request_listeners(m_extension, *document_id);
    }
    // NB: The listeners of a page that left its extension are gone.
    stop_holding_requests(m_started_document_id.has_value() ? StartFailed::No : StartFailed::Yes);
}

bool ExtensionBackgroundPage::is_in(CanonicalTraversable const& traversable) const
{
    return m_view && m_view->has_traversable() && &m_view->traversable() == &traversable;
}

void ExtensionBackgroundPage::message_or_port_waits_for_start()
{
    watch_responsiveness_of_start();
}

void ExtensionBackgroundPage::request_waits_for_start()
{
    if (!m_check_count_when_requests_began_to_wait.has_value())
        m_check_count_when_requests_began_to_wait = ResponsivenessWatch::check_count();
    watch_responsiveness_of_start();
}

void ExtensionBackgroundPage::watch_responsiveness_of_start()
{
    if (m_start_responsiveness_watch || m_start_has_ended)
        return;
    // NB: Placement moves the page to the extension's process as it loads, and a page that closes leaves the document
    //     to another, so the watch follows the process that runs the document. A request may wait before the view
    //     exists; the watch then watches nothing until it does.
    m_start_responsiveness_watch = ResponsivenessWatch::create_following([this]() -> Vector<NonnullRefPtr<WebContentPage>> {
        if (!m_view || !m_view->has_traversable())
            return {};
        auto host = m_view->traversable().active_document().host();
        if (!host || !host->is_open())
            return {};
        m_watched_start_serial = m_start_serial;
        return { host.release_nonnull() }; }, [this] {
        // NB: The page stopped responding before it crashed and started again, so the watch goes on with the new one.
        if (m_watched_start_serial != m_start_serial) {
            m_start_responsiveness_watch = nullptr;
            watch_responsiveness_of_start();
            return;
        }
        // NB: Requests that come later still wait for the page. The check that the process missed can be from before the
        //     requests began to wait, so they go on only once a whole interval has passed since then.
        if (!ExtensionWebRequests::is_holding_request_for(m_extension))
            m_check_count_when_requests_began_to_wait = {};
        auto const& check_count = m_check_count_when_requests_began_to_wait;
        if (!check_count.has_value() || ResponsivenessWatch::check_count() < *check_count + 2) {
            warnln("The background page of the extension {} does not respond, so the messages that wait for it go on", m_extension.id());
            m_start_responsiveness_watch = nullptr;
            stop_holding_messages();
            if (check_count.has_value())
                watch_responsiveness_of_start();
            return;
        }
        warnln("The background page of the extension {} does not respond, so requests no longer wait for it", m_extension.id());
        stop_holding_requests(StartFailed::Yes); });
}

void ExtensionBackgroundPage::stop_holding_requests(StartFailed start_failed)
{
    m_start_has_failed = start_failed == StartFailed::Yes;
    m_start_responsiveness_watch = nullptr;
    m_check_count_when_requests_began_to_wait = {};
    if (m_extension.clear_primed_web_request_listeners(m_start_has_failed ? Extension::KeepThoseOfProxies::Yes : Extension::KeepThoseOfProxies::No)) {
        ExtensionWebRequests::listeners_may_have_changed();
        ExtensionWebRequests::hold_may_have_ended();
    }
    stop_holding_messages();
}

void ExtensionBackgroundPage::stop_holding_messages()
{
    m_holds_messages = false;
    Vector<u64> ids;
    WebContentPage::for_each_extension_message_waiting_for_background_page(m_extension.uuid(), [&](auto id) { ids.append(id); });
    ExtensionPorts::for_each_port_waiting_for_background_page(m_extension.uuid(), [&](auto id) { ids.append(id); });
    // Messages and ports take their IDs from the same count, so the order of the IDs is the order they were sent in.
    quick_sort(ids);
    for (auto id : ids) {
        WebContentPage::deliver_waiting_extension_message(m_extension, id);
        ExtensionPorts::open_waiting_port(m_extension, id);
    }
}

ExtensionBackgroundPage::HeldArguments::HeldArguments(ExtensionBackgroundPage& page, String json)
    : m_page(page.make_weak_ptr())
    , m_json(move(json))
{
    page.m_size_of_held_arguments += m_json.bytes().size();
}

ExtensionBackgroundPage::HeldArguments::~HeldArguments()
{
    if (m_page)
        m_page->m_size_of_held_arguments -= m_json.bytes().size();
}

ErrorOr<NonnullOwnPtr<ExtensionBackgroundPage::HeldArguments>, String> ExtensionBackgroundPage::hold_arguments(String json)
{
    if (m_size_of_held_arguments + json.bytes().size() > max_size_of_held_arguments)
        return "The messages that wait for the background page to start are too large"_string;
    return make<HeldArguments>(*this, move(json));
}

ExtensionBackgroundPage* ExtensionBackgroundPage::page_holding_messages_of(Extension& extension, Web::HTML::CrossProcessId sender_document_id)
{
    auto* page = extension.background_page();
    if (!page || !page->m_holds_messages)
        return nullptr;
    if (page->m_view && page->m_view->has_traversable()) {
        // NB: The scripts of a document can run before it's committed here.
        auto const& traversable = page->m_view->traversable();
        auto document_to_commit = traversable.document_to_commit();
        if (traversable.active_document().id() == sender_document_id || (document_to_commit && document_to_commit->id() == sender_document_id))
            return nullptr;
    }
    return page;
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/onInstalled
void ExtensionBackgroundPage::fire_installed_once()
{
    auto const& previous_version = m_extension.previous_version();
    if (m_has_fired_installed || (!m_extension.is_new_to_profile() && !previous_version.has_value()))
        return;
    JsonObject details;
    if (m_extension.is_new_to_profile()) {
        details.set("reason"sv, "install"sv);
    } else {
        details.set("reason"sv, "update"sv);
        details.set("previousVersion"sv, *previous_version);
    }
    details.set("temporary"sv, false);
    JsonArray arguments;
    arguments.must_append(move(details));
    if (!deliver_event("runtime.onInstalled"_string, arguments.serialized()))
        return;
    m_has_fired_installed = true;
    // NB: Until now, the extension is told again as it next loads, as after the browser closed before this.
    Application::extension_registry().did_deliver_install_event(m_extension);
}

// NB: The listeners of the page go away with its document, as when its process crashes, and the requests that they choose
//     proxies for may not go out directly until the page added them again.
void ExtensionBackgroundPage::documents_may_have_gone_away()
{
    if (!m_started_document_id.has_value() || active_document_id() == m_started_document_id)
        return;
    m_started_document_id = {};
    m_start_has_ended = false;
    Application::extension_registry().prime_web_request_listeners(m_extension, ExtensionRegistry::OnlyThoseOfProxies::Yes);
}

void ExtensionBackgroundPage::did_crash()
{
    m_view = nullptr;
    // NB: A page that crashes after each load that finishes would reset its count for ever, so its restarts in all
    //     also have a limit. A page that ran for a long time before it crashed is not in such a loop, so that limit
    //     does not count its crash, and a browser that runs for weeks keeps the page.
    auto ran_for_long = m_load_finished_at.has_value() && MonotonicTime::now() - *m_load_finished_at >= crash_loop_run_time;
    if (ran_for_long)
        m_restarts_in_total = 0;
    if (m_restarts_after_crashes >= max_restarts_after_crashes || m_restarts_in_total >= max_restarts_in_total) {
        warnln("The background page of the extension {} crashed too often, and is not started again", m_extension.id());
        stop_holding_requests(StartFailed::Yes);
        did_stop_for_good("The background page crashed too often"_string);
        return;
    }
    ++m_restarts_after_crashes;
    ++m_restarts_in_total;
    warnln("The background page of the extension {} crashed, starting it again", m_extension.id());
    m_extension.pages_process_lost();
    start();
}

}
