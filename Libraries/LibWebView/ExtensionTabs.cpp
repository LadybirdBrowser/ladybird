/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/Array.h>
#include <AK/GenericShorthands.h>
#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/NeverDestroyed.h>
#include <AK/QuickSort.h>
#include <AK/TemporaryChange.h>
#include <AK/TypeCasts.h>
#include <AK/Weakable.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/ShareableBitmap.h>
#include <LibThreading/ThreadPool.h>
#include <LibURL/InternalURLs.h>
#include <LibURL/Origin.h>
#include <LibURL/Parser.h>
#include <LibUnicode/Locale.h>
#include <LibWebCommon/Page/Screenshot.h>
#include <LibWebCommon/WebExtensions/DocumentId.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/DisplayCaptureManager.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionActions.h>
#include <LibWebView/ExtensionBackgroundPage.h>
#include <LibWebView/ExtensionContentScripts.h>
#include <LibWebView/ExtensionPorts.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/ExtensionTheme.h>
#include <LibWebView/PageTranslation.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/Settings.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WebUI/ExtensionsUI.h>
#include <LibWebView/WorkerAgentManager.h>
#include <RustFFI.h>

namespace WebView::ExtensionTabs {

// The events of tabs and windows, as the bits of the events that a document listens to.
enum class Event : u16 {
    Created = 1 << 0,
    Updated = 1 << 1,
    Removed = 1 << 2,
    Activated = 1 << 3,
    ZoomChange = 1 << 4,
    Moved = 1 << 5,
    Attached = 1 << 6,
    Detached = 1 << 7,
    Highlighted = 1 << 8,
    WindowCreated = 1 << 9,
    WindowRemoved = 1 << 10,
    WindowFocusChanged = 1 << 11,
    WindowBoundsChanged = 1 << 12,
};

// The event with the qualified name, such as tabs.onCreated.
static Optional<Event> event_named(StringView name)
{
    struct NamedEvent {
        StringView name;
        Event event;
    };
    static constexpr Array events {
        NamedEvent { "tabs.onCreated"sv, Event::Created },
        NamedEvent { "tabs.onUpdated"sv, Event::Updated },
        NamedEvent { "tabs.onRemoved"sv, Event::Removed },
        NamedEvent { "tabs.onActivated"sv, Event::Activated },
        NamedEvent { "tabs.onZoomChange"sv, Event::ZoomChange },
        NamedEvent { "tabs.onMoved"sv, Event::Moved },
        NamedEvent { "tabs.onAttached"sv, Event::Attached },
        NamedEvent { "tabs.onDetached"sv, Event::Detached },
        NamedEvent { "tabs.onHighlighted"sv, Event::Highlighted },
        NamedEvent { "windows.onCreated"sv, Event::WindowCreated },
        NamedEvent { "windows.onRemoved"sv, Event::WindowRemoved },
        NamedEvent { "windows.onFocusChanged"sv, Event::WindowFocusChanged },
        NamedEvent { "windows.onBoundsChanged"sv, Event::WindowBoundsChanged },
    };
    for (auto const& event : events) {
        if (event.name == name)
            return event.event;
    }
    return {};
}

// The events that the change tells of, as bits.
static u16 events_of(FFI::FfiPlacementEvent const& event)
{
    switch (event.kind) {
    case FFI::FfiPlacementEventKind::WindowCreated:
        return to_underlying(Event::WindowCreated);
    case FFI::FfiPlacementEventKind::WindowBoundsChanged:
        return to_underlying(Event::WindowBoundsChanged);
    case FFI::FfiPlacementEventKind::TabCreated:
        return to_underlying(Event::Created);
    case FFI::FfiPlacementEventKind::TabRemoved:
        return to_underlying(Event::Removed);
    case FFI::FfiPlacementEventKind::TabDetached:
        return to_underlying(Event::Detached);
    case FFI::FfiPlacementEventKind::TabAttached:
        return to_underlying(Event::Attached);
    case FFI::FfiPlacementEventKind::TabMoved:
        return to_underlying(Event::Moved);
    case FFI::FfiPlacementEventKind::TabActivated:
        return to_underlying(Event::Activated) | to_underlying(Event::Highlighted);
    case FFI::FfiPlacementEventKind::WindowRemoved:
        return to_underlying(Event::WindowRemoved);
    case FFI::FfiPlacementEventKind::FocusChanged:
        return to_underlying(Event::WindowFocusChanged);
    }
    VERIFY_NOT_REACHED();
}

// Which window each tab is in, where, and which window has the focus, as the Hub derives it from the reports of the UI's
// windows and the lifetime of views. See window_model.rs.
FFI::WindowModel& window_model()
{
    static FFI::WindowModel* model = FFI::web_extensions_window_model_create();
    return *model;
}

static u64 now_in_milliseconds()
{
    return static_cast<u64>(MonotonicTime::now().milliseconds());
}

// The window that had the focus last of those that extensions that run in private windows, or else the others, see.
static Optional<u64> last_focused_window(IsPrivate may_be_private)
{
    auto window_id = FFI::web_extensions_window_model_last_focused_window(&window_model(), may_be_private == IsPrivate::Yes);
    return window_id != 0 ? Optional<u64> { window_id } : Optional<u64> {};
}

static Optional<FFI::FfiPlacement> placement_of(ViewImplementation const& view)
{
    FFI::FfiPlacement placement {};
    if (!FFI::web_extensions_window_model_placement(&window_model(), view.view_id(), &placement))
        return {};
    return placement;
}

// NB: Extensions stay loaded until the browser exits.
static bool s_an_extension_is_loaded = false;

// What a tab that extensions know of showed when they last heard of it, from which the Hub tells what changed.
struct TabState {
    ByteString url;
    ByteString title;
    ByteString favicon_url;
    bool loading { false };
    bool pinned { false };
    bool audible { false };
    bool muted { false };
    bool discarded { false };
    bool auto_discardable { true };
    ExtensionTabSharingState sharing_state;
    double zoom { 1 };
    bool zoom_is_per_tab { false };
};

static HashMap<u64, TabState>& tab_states()
{
    static NeverDestroyed<HashMap<u64, TabState>> states;
    return *states;
}

// The events that each document of an extension listens to.
static HashMap<Web::HTML::CrossProcessId, u16>& listening_documents()
{
    static NeverDestroyed<HashMap<Web::HTML::CrossProcessId, u16>> documents;
    return *documents;
}

bool is_tab(ViewImplementation const& view)
{
    return view.is_exposed_to_webdriver();
}

bool is_tab_of(Extension const& extension, ViewImplementation const& view)
{
    return is_tab(view) && extension.may_run_in(view.is_private());
}

static ExtensionTabSharingState sharing_state_of(ViewImplementation const& view)
{
    ExtensionTabSharingState sharing_state;
    for (auto device : CAPTURE_DEVICES) {
        auto capturing = view.is_capturing(device);
        switch (device) {
        case CaptureDevice::Microphone:
            sharing_state.microphone = capturing;
            break;
        case CaptureDevice::Camera:
            sharing_state.camera = capturing;
            break;
        }
    }
    // A monitor shows whatever is on it, the windows that the tab also shares included.
    for (auto const& source : DisplayCaptureManager::the().sources_shared_by(view.view_id())) {
        if (sharing_state.screen != ScreenCapture::SurfaceKind::Monitor)
            sharing_state.screen = source.kind;
    }
    return sharing_state;
}

// A discarded tab can have a URL before its first navigation. Match page actions against the same URL
// that extensions see in tabs.Tab.
static URL::URL url_of(ViewImplementation const& view)
{
    return view.deferred_first_load().value_or_lazy_evaluated([&] { return view.url(); });
}

static TabState state_of(ViewImplementation const& view)
{
    return {
        .url = url_of(view).serialize().to_byte_string(),
        .title = view.title().to_utf8().to_byte_string(),
        .favicon_url = view.favicon_url_for_extensions(),
        .loading = view.is_loading(),
        .pinned = view.is_pinned(),
        .audible = view.is_playing_audio(),
        .muted = view.page_mute_state() == Web::HTML::MuteState::Muted,
        .discarded = view.is_discarded(),
        .auto_discardable = view.is_auto_discardable(),
        .sharing_state = sharing_state_of(view),
        .zoom = view.zoom_level(),
        .zoom_is_per_tab = view.zoom_is_per_tab(),
    };
}

struct PlacedView {
    ViewImplementation* view { nullptr };
    FFI::FfiPlacement placement;
};

// The tabs that extensions see, in the order of their windows and of their places in them. A tab that waits for the UI to
// put it in a window is where extensions last heard it was, and a tab that they never heard of is none that they see.
static Vector<PlacedView> placed_tab_views()
{
    Vector<PlacedView> views;
    ViewImplementation::for_each_view([&](ViewImplementation& view) {
        if (!is_tab(view))
            return IterationDecision::Continue;
        if (auto placement = placement_of(view); placement.has_value())
            views.append({ &view, *placement });
        return IterationDecision::Continue;
    });
    quick_sort(views, [](auto const& a, auto const& b) {
        if (a.placement.window_id != b.placement.window_id)
            return a.placement.window_id < b.placement.window_id;
        return a.placement.index < b.placement.index;
    });
    return views;
}

// NB: The tabs that are open as the first extension loads, as when the user installs one while browsing, are known from
//     then on too, so that their changes reach extensions as those of tabs opened later do.
void extension_did_load(Extension& extension)
{
    auto has_page_action = extension.has_page_action();
    if (s_an_extension_is_loaded && !extension.has_side_panel_permission() && !has_page_action)
        return;
    for (auto const& placed : placed_tab_views()) {
        if (!s_an_extension_is_loaded)
            tab_states().set(placed.view->view_id(), state_of(*placed.view));
        if (has_page_action && extension.may_run_in(placed.view->is_private()))
            extension.tab_did_change(placed.view->view_id(), url_of(*placed.view));
        if (extension.has_side_panel_permission())
            extension.register_side_panel(placed.placement.window_id, placed.view->view_id());
    }
    s_an_extension_is_loaded = true;
}

static ExtensionTab tab_of(ViewImplementation const& view, FFI::FfiPlacement placement)
{
    auto state = state_of(view);
    return {
        .id = view.view_id(),
        .successor_tab_id = placement.successor_tab_id,
        .opener_tab_id = placement.opener_tab_id,
        .index = placement.index,
        .window_id = placement.window_id,
        .active = placement.active && !state.discarded,
        .focused = placement.active && !state.discarded && placement.window_id == FFI::web_extensions_window_model_focused_window(&window_model()),
        .pinned = state.pinned,
        .audible = state.audible,
        .muted = state.muted,
        .discarded = state.discarded,
        .auto_discardable = state.auto_discardable,
        .last_mute_extension_id = view.last_mute_extension_id(),
        .sharing_state = state.sharing_state,
        .loading = state.loading,
        .zoom = state.zoom,
        .default_zoom = Application::settings().zoom_for_host({}, IsPrivate::No),
        .zoom_is_per_tab = state.zoom_is_per_tab,
        .last_accessed = placement.last_accessed,
        // The size of the tab in UI pixels stays the same when the page is zoomed.
        .size = view.viewport_size().to_type<int>().to_type<double>().scaled(1.0 / view.device_pixel_ratio()).to_rounded<int>(),
        .url = move(state.url),
        .title = move(state.title),
        .favicon_url = move(state.favicon_url),
        .is_private = view.is_private() == IsPrivate::Yes,
    };
}

static Optional<ExtensionTab> tab_of(ViewImplementation const& view)
{
    auto placement = placement_of(view);
    if (!placement.has_value())
        return {};
    return tab_of(view, *placement);
}

static Vector<ExtensionTab> placed_tabs()
{
    auto views = placed_tab_views();
    Vector<ExtensionTab> tabs;
    tabs.ensure_capacity(views.size());
    for (auto const& placed : views)
        tabs.unchecked_append(tab_of(*placed.view, placed.placement));
    return tabs;
}

// Sends the event of a tab that is as private as given to each document of an extension that listens to it and sees the
// tab, with the arguments that the extension sees, if it sees any.
static void fire(Event event, IsPrivate is_private, String const& event_name, Function<Optional<String>(Extension const&)> const& arguments_of)
{
    auto const& documents = listening_documents();
    if (documents.is_empty())
        return;
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (!extension->may_run_in(is_private))
            continue;
        Optional<Optional<String>> arguments;
        WebContentPage::for_each_extension_document(*extension, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) {
            auto events = documents.get(document_id);
            if (!events.has_value() || !(*events & to_underlying(event)))
                return;
            if (!arguments.has_value())
                arguments = arguments_of(*extension);
            if (arguments->has_value())
                page.async_deliver_extension_event(document_id, {}, 0, event_name, arguments->value()); }, WebContentPage::IncludeDocumentsToCommit::Yes);
    }
}

// The window that extensions that do not run in private windows last heard has the focus, or 0 for none.
static u64 s_focused_window_outside_private_windows = 0;

// Tells each document of an extension that listens to them of the events of the change that the extension sees.
static void deliver(Vector<FFI::FfiPlacementEvent> const& events)
{
    // NB: For an extension that does not run in private windows, the focus leaves every window as a private one gets
    //     it, as in other browsers. It hears of that once, as of any change of focus.
    Vector<Optional<u64>> focus_outside_private_windows;
    focus_outside_private_windows.resize(events.size());
    for (size_t i = 0; i < events.size(); ++i) {
        if (events[i].kind != FFI::FfiPlacementEventKind::FocusChanged)
            continue;
        auto window_id = events[i].is_private ? 0 : events[i].window_id;
        if (window_id != s_focused_window_outside_private_windows)
            focus_outside_private_windows[i] = s_focused_window_outside_private_windows = window_id;
    }
    auto const& documents = listening_documents();
    if (documents.is_empty() || events.is_empty())
        return;
    Optional<Vector<ExtensionTab>> tabs;
    for (auto const& extension : Application::extension_registry().extensions()) {
        struct Listener {
            NonnullRefPtr<WebContentPage> page;
            Web::HTML::CrossProcessId document_id;
            u16 events { 0 };
        };
        Vector<Listener> listeners;
        u16 heard = 0;
        WebContentPage::for_each_extension_document(*extension, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) {
            if (auto events = documents.get(document_id); events.has_value()) {
                listeners.append({ page, document_id, *events });
                heard |= *events;
            } }, WebContentPage::IncludeDocumentsToCommit::Yes);
        auto runs_in_private_windows = extension->may_run_in(IsPrivate::Yes);
        for (size_t i = 0; i < events.size(); ++i) {
            auto event = events[i];
            if (!(heard & events_of(event)))
                continue;
            if (!runs_in_private_windows && event.kind == FFI::FfiPlacementEventKind::FocusChanged) {
                if (!focus_outside_private_windows[i].has_value())
                    continue;
                event.window_id = *focus_outside_private_windows[i];
            } else if (!runs_in_private_windows && event.is_private) {
                continue;
            }
            if (!tabs.has_value())
                tabs = placed_tabs();
            extension->for_each_placement_event(event, *tabs, window_model(), [&](StringView name, String const& arguments) {
                auto bit = event_named(name);
                VERIFY(bit.has_value());
                auto event_name = MUST(String::from_utf8(name));
                for (auto const& [page, document_id, listened] : listeners) {
                    if (listened & to_underlying(*bit))
                        page->async_deliver_extension_event(document_id, {}, 0, event_name, arguments);
                }
            });
        }
    }
}

// Tells the pages of the tab, and of the popups that it opened, which window it is in, for extension.getViews() and
// runtime.getContexts().
static void send_window_to_pages(ViewImplementation& view)
{
    auto window_id = window_id_of(view);
    ViewImplementation::for_each_view([&](ViewImplementation& each) {
        auto is_popup_of_view = each.is_extension_popup() && each.owner_view_id() == view.view_id();
        if ((&each != &view && !is_popup_of_view) || !each.has_traversable())
            return IterationDecision::Continue;
        each.traversable().for_each_hosting_page([&](WebContentPage& page) {
            if (is_popup_of_view)
                page.async_set_extension_view(Web::WebExtensions::ExtensionViewType::Popup, {}, window_id);
            else
                page.async_set_extension_view(Web::WebExtensions::ExtensionViewType::Tab, view.view_id(), window_id);
        });
        return IterationDecision::Continue;
    });
}

static void settle_awaited_tabs(Optional<u64> closing_view_id = {});
static void schedule_tick();
static void place_opened_tab(WeakPtr<ViewImplementation> const&);

enum class DeliverEvents : u8 {
    Now,
    // NB: The view of a tab is on its way out, and the browser may be too, so the events go out once the event loop runs.
    Later,
};

// The events of the changes that are not delivered yet, in the order in which the model made them.
static Vector<Vector<FFI::FfiPlacementEvent>>& undelivered_events()
{
    static NeverDestroyed<Vector<Vector<FFI::FfiPlacementEvent>>> events;
    return *events;
}

static void send_changed_openers();

static void deliver_undelivered_events()
{
    auto batches = move(undelivered_events());
    for (auto const& events : batches)
        deliver(events);
    // Tell extensions of a replacement opener only after they have seen its new tab ID.
    send_changed_openers();
}

// Whether the extension of the background page runs in private windows. The view knows its extension before it commits
// the URL of the extension, as the window that the page acts from is sent to it before that.
static IsPrivate background_page_may_be_private(ViewImplementation const& view)
{
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (auto* page = extension->background_page(); page && page->is_shown_in(view))
            return extension->may_run_in(IsPrivate::Yes) ? IsPrivate::Yes : IsPrivate::No;
    }
    return IsPrivate::No;
}

// Tells the background pages which window they act from, which is the window that had the focus last of those that
// their extension sees.
static void send_window_to_background_pages()
{
    static Optional<u64> s_sent_window_id;
    static Optional<u64> s_sent_window_id_outside_private_windows;
    auto current = last_focused_window(IsPrivate::Yes);
    auto current_outside_private_windows = last_focused_window(IsPrivate::No);
    auto testing = Application::web_content_options().is_test_mode == IsTestMode::Yes;
    if (!testing && current == s_sent_window_id && current_outside_private_windows == s_sent_window_id_outside_private_windows)
        return;
    s_sent_window_id = current;
    s_sent_window_id_outside_private_windows = current_outside_private_windows;
    ViewImplementation::for_each_view([&](ViewImplementation& view) {
        if (view.is_extension_background_page() && view.has_traversable()) {
            auto window = testing ? window_id_of(view) : background_page_may_be_private(view) == IsPrivate::Yes ? current
                                                                                                                : current_outside_private_windows;
            view.traversable().for_each_hosting_page([&](WebContentPage& page) {
                page.async_set_extension_view(Web::WebExtensions::ExtensionViewType::BackgroundPage, {}, window);
            });
        }
        return IterationDecision::Continue;
    });
}

static bool tab_url_changed(ViewImplementation const& view, URL::URL const& url)
{
    bool refresh_actions = false;
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (extension->may_run_in(view.is_private()))
            refresh_actions |= extension->tab_did_change(view.view_id(), url);
    }
    return refresh_actions;
}

static NeverDestroyed<TabSuccessorHandler> s_ui_tab_successor_handler;

void set_ui_tab_successor_handler(TabSuccessorHandler handler)
{
    *s_ui_tab_successor_handler = move(handler);
}

static void send_changed_successors()
{
    FFI::web_extensions_window_model_take_successor_changes(&window_model(), [](u64 tab_id, u64 successor) {
        if (*s_ui_tab_successor_handler)
            (*s_ui_tab_successor_handler)(tab_id, successor ? Optional<u64> { successor } : Optional<u64> {});
    });
}

void keep_tab_links(u64 tab_id)
{
    FFI::web_extensions_window_model_keep_tab_links(&window_model(), tab_id);
}

void release_tab_links(u64 tab_id, Optional<u64> replacement)
{
    FFI::web_extensions_window_model_release_tab_links(&window_model(), tab_id, replacement.value_or(0));
    send_changed_successors();
    send_changed_openers();
}

// What the Hub does as the placement of tabs changes, with the events of the change.
static void placement_did_change(Vector<FFI::FfiPlacementEvent> events, DeliverEvents when = DeliverEvents::Now)
{
    schedule_tick();
    bool refresh_actions = false;
    send_changed_successors();
    for (auto const& event : events) {
        using Kind = FFI::FfiPlacementEventKind;
        if (s_an_extension_is_loaded && first_is_one_of(event.kind, Kind::WindowCreated, Kind::WindowRemoved, Kind::TabCreated, Kind::TabRemoved, Kind::TabDetached, Kind::TabActivated)) {
            for (auto const& extension : Application::extension_registry().extensions())
                refresh_actions |= extension->did_change_placement(event);
        }
        if (event.kind == FFI::FfiPlacementEventKind::TabDetached)
            Application::the().close_extension_sidebar_for_tab(event.other_id, event.tab_id);
        if (event.kind == FFI::FfiPlacementEventKind::TabActivated)
            Application::the().refresh_extension_sidebar(event.window_id, true);
        if (event.kind == FFI::FfiPlacementEventKind::WindowCreated)
            ExtensionTheme::window_created(event.window_id);
        if (event.kind == FFI::FfiPlacementEventKind::WindowRemoved) {
            ExtensionTheme::window_removed(event.window_id);
            Application::the().close_extension_sidebars_in_window(event.window_id);
        }
        if (event.kind == FFI::FfiPlacementEventKind::TabRemoved) {
            Application::the().close_extension_sidebar_for_tab(event.window_id, event.tab_id);
            tab_states().remove(event.tab_id);
            continue;
        }
        if (event.kind != FFI::FfiPlacementEventKind::TabCreated && event.kind != FFI::FfiPlacementEventKind::TabAttached)
            continue;
        auto view = ViewImplementation::find_view_by_id(event.tab_id);
        if (!view.has_value())
            continue;
        if (event.kind == FFI::FfiPlacementEventKind::TabCreated && s_an_extension_is_loaded) {
            tab_states().set(event.tab_id, state_of(*view));
            if (auto url = url_of(*view); url != URL::about_blank())
                refresh_actions |= tab_url_changed(*view, url);
        }
        send_window_to_pages(*view);
    }
    if (refresh_actions)
        Application::the().extensions_did_change();
    // Schedule delivery before the callbacks that wait for the change, so that windows.onRemoved
    // also precedes the resolution of windows.remove() when the last tab closes.
    if (when == DeliverEvents::Later)
        Core::deferred_invoke(deliver_undelivered_events);
    settle_awaited_tabs();
    send_window_to_background_pages();
    // NB: Events that wait for the event loop go out before those of a later change, so that extensions hear of the
    //     changes in the order in which they happened.
    undelivered_events().append(move(events));
    if (when == DeliverEvents::Now)
        deliver_undelivered_events();
}

static void collect_placement_event(void* context, FFI::FfiPlacementEvent const* event)
{
    static_cast<Vector<FFI::FfiPlacementEvent>*>(context)->append(*event);
}

static bool has_ui()
{
    return Application::the().ui_places_tabs_in_windows();
}

static void tick()
{
    Vector<FFI::FfiPlacementEvent> events;
    FFI::web_extensions_window_model_tick(&window_model(), has_ui(), now_in_milliseconds(), &events, collect_placement_event);
    placement_did_change(move(events));
}

// NB: A tab that waits for the UI to put it in a window becomes a window of its own once it waited long enough.
static void schedule_tick()
{
    static NeverDestroyed<NonnullRefPtr<Core::Timer>> timer { Core::Timer::create_single_shot(AK::Duration::zero(), tick) };
    auto deadline = FFI::web_extensions_window_model_next_deadline(&window_model());
    if (deadline == 0) {
        (*timer)->stop();
        return;
    }
    auto now = now_in_milliseconds();
    (*timer)->restart(AK::Duration::from_milliseconds(static_cast<i64>(deadline > now ? deadline - now : 0)));
}

static_assert(WindowReport::max_view_count == FFI::WINDOW_REPORT_MAX_TABS);

void wait_for_window_report(u64 tab_id)
{
    FFI::web_extensions_window_model_wait_for_window_report(&window_model(), tab_id);
    schedule_tick();
}

bool window_did_report(WindowReport const& report)
{
    Vector<u64> view_ids;
    view_ids.ensure_capacity(report.view_ids.size());
    for (auto const& view_id : report.view_ids) {
        // NB: The privacy of a tab is that of its view, so a report that mixes them tells nothing true.
        if (view_id.has_value()) {
            if (auto view = ViewImplementation::find_view_by_id(*view_id); view.has_value() && (view->is_private() == IsPrivate::Yes) != report.is_private)
                return false;
        }
        view_ids.unchecked_append(view_id.value_or(0));
    }
    FFI::FfiWindowReport ffi_report {
        .key = report.window_key,
        .is_popup = report.is_popup,
        .state = to_underlying(report.state),
        .focused = report.is_focused,
        .closing = report.is_closing,
        .left = report.bounds.x(),
        .top = report.bounds.y(),
        .width = report.bounds.width(),
        .height = report.bounds.height(),
        .view_ids = view_ids.data(),
        .view_count = view_ids.size(),
        .current = report.current_index.has_value() ? static_cast<i64>(*report.current_index) : -1,
        .moved_view_id = report.moved_view_id.value_or(0),
        .is_private = report.is_private,
        .title_preface = { report.title_preface.bytes().data(), report.title_preface.bytes().size() },
    };
    Vector<FFI::FfiPlacementEvent> events;
    auto accepted = FFI::web_extensions_window_model_report(&window_model(), &ffi_report, has_ui(), now_in_milliseconds(), &events, collect_placement_event);
    placement_did_change(move(events));
    return accepted;
}

// Closes the tab as the UI does once its pages may close.
void close_tab(ViewImplementation& view)
{
    auto weak_view = view.make_weak_ptr();
    if (view.page().is_open())
        view.prepare_for_close_without_prompting()();
    if (weak_view && weak_view->on_close)
        weak_view->on_close();
}

static NeverDestroyed<WindowRequestHandler> s_ui_window_request_handler;
static bool s_ui_is_starting;

void set_ui_window_request_handler(WindowRequestHandler handler)
{
    s_ui_is_starting = !!handler;
    *s_ui_window_request_handler = move(handler);
    if (!s_ui_is_starting)
        settle_awaited_tabs();
}

void ui_did_start()
{
    s_ui_is_starting = false;
    settle_awaited_tabs();
}

// The windows that the pages of tests reported, by their keys, with the views of those pages.
static HashMap<u64, u64>& test_window_owners()
{
    static NeverDestroyed<HashMap<u64, u64>> owners;
    return *owners;
}

// The requests that the page of a test plays the UI for and did not ask for yet, and its question for the next one.
struct TestUi {
    bool starting { false };
    HashTable<String> extension_uuids;
    Vector<String> requests;
    Function<void(String)> waiting;
    HashMap<u64, WindowRequestCallback> pending;
    bool handles_discards { false };
    // NB: The tabs that the page opens wait for their place in a window until it releases them, as tabs wait for the UI.
    bool holds_tab_placement { false };
    Vector<WeakPtr<ViewImplementation>> held_tabs;
};

static HashMap<u64, TestUi>& test_uis()
{
    static NeverDestroyed<HashMap<u64, TestUi>> uis;
    return *uis;
}

void register_extension_for_testing(u64 test_view_id, String const& uuid)
{
    test_uis().ensure(test_view_id).extension_uuids.set(uuid);
}

static bool ui_is_starting_for(String const& extension_uuid)
{
    if (Application::web_content_options().is_test_mode == IsTestMode::No)
        return s_ui_is_starting;
    for (auto const& entry : test_uis()) {
        if (entry.value.starting && entry.value.extension_uuids.contains(extension_uuid))
            return true;
    }
    return false;
}

static Optional<u64> last_focused_window_for_testing(ViewImplementation const& view)
{
    if (!view.has_traversable())
        return {};
    auto const& uuid = view.traversable().active_document().extension_uuid();
    if (!uuid.has_value())
        return {};
    for (auto const& [test_view_id, ui] : test_uis()) {
        if (!ui.extension_uuids.contains(*uuid))
            continue;
        auto window_id = FFI::web_extensions_window_model_last_focused_window_for_testing(&window_model(), test_view_id, background_page_may_be_private(view) == IsPrivate::Yes, [](u64 owner, u64 key) {
            return test_window_owners().get(key) == owner;
        });
        if (window_id != 0)
            return window_id;
    }
    return {};
}

static JsonObject window_request_json(WindowRequest const& request)
{
    static constexpr Array kind_names { "move"sv, "activate"sv, "pin"sv, "create"sv, "update"sv, "close"sv, "removeTab"sv };
    JsonObject object;
    object.set("kind"sv, kind_names[to_underlying(request.kind)]);
    JsonArray moves;
    for (auto const& tab_move : request.moves) {
        JsonObject step;
        step.set("tab"sv, tab_move.view_id);
        step.set("window"sv, tab_move.window_key);
        step.set("index"sv, tab_move.index);
        moves.must_append(move(step));
    }
    object.set("moves"sv, move(moves));
    if (request.view_id.has_value())
        object.set("tab"sv, *request.view_id);
    object.set("window"sv, request.window_key);
    object.set("pinned"sv, request.pinned);
    JsonArray urls;
    for (auto const& url : request.urls)
        urls.must_append(url.serialize());
    object.set("urls"sv, move(urls));
    object.set("allowScriptsToClose"sv, request.allow_scripts_to_close);
    if (request.title_preface.has_value())
        object.set("titlePreface"sv, *request.title_preface);
    if (request.focused.has_value())
        object.set("focused"sv, *request.focused);
    if (request.state.has_value()) {
        static constexpr Array state_names { "normal"sv, "minimized"sv, "maximized"sv, "fullscreen"sv };
        object.set("state"sv, state_names[to_underlying(*request.state)]);
    }
    object.set("popup"sv, request.is_popup);
    object.set("private"sv, request.is_private);
    auto set_bound = [&](StringView name, Optional<i32> value) {
        if (value.has_value())
            object.set(name, *value);
    };
    set_bound("left"sv, request.left);
    set_bound("top"sv, request.top);
    set_bound("width"sv, request.width);
    set_bound("height"sv, request.height);
    object.set("drawAttention"sv, request.draw_attention);
    return object;
}

static void send_to_test_ui(u64 test_view_id, JsonObject request, WindowRequestCallback on_done)
{
    static u64 s_next_test_request_id = 1;
    auto id = s_next_test_request_id++;
    request.set("id"sv, id);
    auto request_json = request.serialized();
    auto& ui = test_uis().ensure(test_view_id);
    ui.pending.set(id, move(on_done));
    if (auto waiting = move(ui.waiting))
        waiting(move(request_json));
    else
        ui.requests.append(move(request_json));
}

// Asks whoever does the requests for the window with the key to do the request, and calls `on_done` once it answered.
// NB: The answer comes after the reports of the change, but a tab that the UI opened for it may be one that extensions
//     hear of only once the event loop runs, so the call settles after that.
// NB: The page of the test that reported the window does its requests, or else the UI.
static void send_window_request(u64 window_key, WindowRequest request, WindowRequestCallback on_done)
{
    auto test_view_id = test_window_owners().get(window_key);
    if (!test_view_id.has_value() && !*s_ui_window_request_handler)
        return on_done("The window cannot be changed"_string, {});

    auto finish = [on_done = move(on_done)](Optional<String> error, Optional<u64> window_key) mutable {
        Core::deferred_invoke([on_done = move(on_done), error = move(error), window_key] {
            on_done(error, window_key);
        });
    };
    if (!test_view_id.has_value())
        return (*s_ui_window_request_handler)(request, move(finish));

    auto tab_to_pin = request.kind == WindowRequest::Kind::SetTabPinned ? request.view_id : Optional<u64> {};
    send_to_test_ui(*test_view_id, window_request_json(request), [tab_to_pin, pinned = request.pinned, finish = move(finish)](Optional<String> error, Optional<u64> window_key) mutable {
        if (!error.has_value() && tab_to_pin.has_value()) {
            if (auto tab = ViewImplementation::find_view_by_id(*tab_to_pin); tab.has_value())
                tab->set_pinned(pinned);
        }
        finish(move(error), window_key);
    });
}

// A headless tab normally starts saving its history at once. Let the test that reported its window answer first,
// as the UI does, so it can reliably act while the discard is pending.
bool request_discard_for_testing(ViewImplementation& tab, u64 generation)
{
    auto placement = placement_of(tab);
    if (!placement.has_value())
        return false;
    auto key = window_key_of(placement->window_id);
    if (!key.has_value())
        return false;
    auto owner = test_window_owners().get(*key);
    if (!owner.has_value())
        return false;
    auto ui = test_uis().find(*owner);
    if (ui == test_uis().end() || !ui->value.handles_discards)
        return false;

    JsonObject request;
    request.set("kind"sv, "discard"sv);
    request.set("tab"sv, tab.view_id());
    request.set("window"sv, *key);
    send_to_test_ui(*owner, move(request), [weak_tab = tab.make_weak_ptr(), generation](Optional<String> error, Optional<u64>) {
        if (!weak_tab)
            return;
        if (error.has_value())
            weak_tab->did_decline_discard(generation);
        else
            (void)weak_tab->keep_state_for_discarding(generation);
    });
    return true;
}

// The page of a test that played the UI is gone, and with it its windows and the answers to its requests.
static void test_ui_did_close(u64 test_view_id)
{
    auto ui = test_uis().take(test_view_id);
    if (ui.has_value() && !ui->held_tabs.is_empty()) {
        // NB: The view of the page may be on its way out, so the tabs are placed once the event loop runs.
        Core::deferred_invoke([held_tabs = move(ui->held_tabs)] {
            for (auto const& tab : held_tabs)
                place_opened_tab(tab);
        });
    }
    Vector<u64> keys;
    for (auto const& [key, view_id] : test_window_owners()) {
        if (view_id == test_view_id)
            keys.append(key);
    }
    Vector<FFI::FfiPlacementEvent> events;
    for (auto key : keys) {
        test_window_owners().remove(key);
        FFI::web_extensions_window_model_forget_window(&window_model(), key, has_ui(), now_in_milliseconds(), &events, collect_placement_event);
    }
    placement_did_change(move(events), DeliverEvents::Later);
    if (ui.has_value()) {
        for (auto& pending : ui->pending)
            pending.value("The browser window is gone"_string, {});
    }
}

// The page of a test owns a window from the first report of it that the browser takes. A report holds the window for its
// page before it opens or closes tabs, so that another test cannot take the window while it waits, and lets it go if the
// browser does not take the report.
// NB: The owner is set before the report counts, as what the report settles may send the window a request at once.
static bool test_window_did_report(WindowReport const& report, bool holds_new_window)
{
    if (window_did_report(report))
        return true;
    if (holds_new_window)
        test_window_owners().remove(report.window_key);
    return false;
}

static void report_window_for_testing(ViewImplementation& view, StringView report_json, Function<void(String)> answer)
{
    // NB: The windows of tests have keys of their own, far from those of a UI, so that tests that run at once never share
    //     a window.
    static u64 s_next_window_key = 1ull << 48;
    auto parsed = JsonValue::from_string(report_json);
    if (parsed.is_error() || !parsed.value().is_object()) {
        answer("The report is not an object"_string);
        return;
    }
    auto const& object = parsed.value().as_object();
    WindowReport report;
    report.window_key = object.get_u64("window"sv).value_or(0);
    if (report.window_key == 0)
        report.window_key = s_next_window_key++;
    if (auto owner = test_window_owners().get(report.window_key); owner.has_value() && *owner != view.view_id()) {
        answer("The window belongs to another test"_string);
        return;
    }
    // NB: A report that the browser would not take opens and closes no tabs.
    if (!FFI::web_extensions_window_model_takes_reports_of(&window_model(), report.window_key)) {
        answer("The browser did not take the report"_string);
        return;
    }
    report.is_popup = object.get_bool("popup"sv).value_or(false);
    report.bounds = {
        object.get_i32("left"sv).value_or(0),
        object.get_i32("top"sv).value_or(0),
        object.get_i32("width"sv).value_or(0),
        object.get_i32("height"sv).value_or(0),
    };
    report.title_preface = object.get_string("titlePreface"sv).value_or(String {});
    report.is_private = object.get_bool("private"sv).value_or(false);
    report.is_focused = object.get_bool("focused"sv).value_or(false);
    report.is_closing = object.get_bool("closing"sv).value_or(false);
    if (auto current = object.get_u32("current"sv); current.has_value())
        report.current_index = *current;
    if (auto moved = object.get_u64("moved"sv); moved.has_value())
        report.moved_view_id = *moved;
    auto state = object.get_string("state"sv).value_or("normal"_string);
    if (state == "minimized"sv)
        report.state = WindowState::Minimized;
    else if (state == "maximized"sv)
        report.state = WindowState::Maximized;
    else if (state == "fullscreen"sv)
        report.state = WindowState::Fullscreen;
    // NB: The report is checked before it opens new tabs, so that a report that the browser would not take opens none.
    auto tabs = object.get_array("tabs"sv);
    auto tab_count = tabs.has_value() ? tabs->size() : 0;
    HashTable<u64> named_tabs;
    for (size_t i = 0; i < tab_count; ++i) {
        auto const& tab = tabs->at(i);
        if (tab.is_string() && tab.as_string().is_one_of("new"sv, "private"sv))
            continue;
        auto view_id = tab.is_string() && tab.as_string() == "this"sv ? Optional<u64> { view.view_id() } : tab.get_u64();
        if (!tab.is_null() && !view_id.has_value()) {
            answer("A tab of the report is not one"_string);
            return;
        }
        if (view_id.has_value() && named_tabs.set(*view_id) != HashSetResult::InsertedNewEntry) {
            answer("The report names a tab twice"_string);
            return;
        }
    }
    if (tab_count > WindowReport::max_view_count || (report.current_index.has_value() && *report.current_index >= tab_count)) {
        answer("The report has too many tabs, or its current tab is not one of them"_string);
        return;
    }
    auto holds_new_window = test_window_owners().set(report.window_key, view.view_id()) == HashSetResult::InsertedNewEntry;
    JsonArray tab_ids;
    if (tabs.has_value()) {
        for (auto const& tab : tabs->values()) {
            Optional<u64> view_id;
            if (tab.is_string() && tab.as_string() == "this"sv) {
                view_id = view.view_id();
            } else if (tab.is_string() && tab.as_string().is_one_of("new"sv, "private"sv)) {
                auto new_view = view.open_blank_new_tab_for_extension(Web::HTML::ActivateTab::Yes, tab.as_string() == "private"sv ? IsPrivate::Yes : IsPrivate::No);
                if (!new_view.has_value()) {
                    if (holds_new_window)
                        test_window_owners().remove(report.window_key);
                    answer("The tab could not be opened"_string);
                    return;
                }
                view_id = new_view->view_id();
            } else if (tab.is_number()) {
                view_id = tab.get_u64();
            }
            report.view_ids.append(view_id);
            if (view_id.has_value())
                tab_ids.must_append(*view_id);
            else
                tab_ids.must_append(JsonValue {});
        }
    }
    if (auto handle_discards = object.get_bool("handleDiscards"sv); handle_discards.has_value())
        test_uis().ensure(view.view_id()).handles_discards = *handle_discards;
    if (object.get_bool("ignoreTabActivations"sv).value_or(false)) {
        for (auto const& view_id : report.view_ids) {
            if (auto tab = ViewImplementation::find_view_by_id(view_id.value_or(0)); tab.has_value() && view_id != view.view_id())
                tab->on_activate_tab = [] { };
        }
    }
    // A test that exercises real background activity can also model the visibility changes from the UI.
    if (object.get_bool("updateVisibility"sv).value_or(false)) {
        for (size_t i = 0; i < report.view_ids.size(); ++i) {
            if (auto tab = ViewImplementation::find_view_by_id(report.view_ids[i].value_or(0)); tab.has_value()) {
                auto selected = report.current_index == i;
                tab->set_current_tab_of_window(selected);
                tab->set_system_visibility_state(selected ? Web::HTML::VisibilityState::Visible : Web::HTML::VisibilityState::Hidden);
            }
        }
    }
    JsonObject reported;
    reported.set("window"sv, report.window_key);
    reported.set("tabs"sv, move(tab_ids));
    // NB: The tabs that the report closes first go away once the event loop runs, as the views of a window that closes
    //     do, and the report comes after that.
    auto closes = object.get_array("close"sv);
    if (!closes.has_value()) {
        answer(test_window_did_report(report, holds_new_window) ? reported.serialized() : "The browser did not take the report"_string);
        return;
    }
    for (auto const& id : closes->values()) {
        auto tab = id.get_u64().has_value() ? ViewImplementation::find_view_by_id(*id.get_u64()) : Optional<ViewImplementation&> {};
        if (tab.has_value() && is_tab(*tab))
            close_tab(*tab);
    }
    Core::deferred_invoke([view_id = view.view_id(), report = move(report), holds_new_window, reported = reported.serialized(), answer = move(answer)] {
        if (!ViewImplementation::find_view_by_id(view_id).has_value())
            return;
        answer(test_window_did_report(report, holds_new_window) ? reported : "The browser did not take the report"_string);
    });
}

void play_ui_for_testing(ViewImplementation& view, StringView action, StringView json, Function<void(String)> answer)
{
    if (action.is_one_of("window-starting"sv, "window-started"sv)) {
        auto& ui = test_uis().ensure(view.view_id());
        ui.starting = action == "window-starting"sv;
        if (!ui.starting)
            settle_awaited_tabs();
        answer({});
        return;
    }
    if (action == "window-report"sv) {
        report_window_for_testing(view, json, move(answer));
        return;
    }
    if (action == "tab-placement-hold"sv) {
        test_uis().ensure(view.view_id()).holds_tab_placement = true;
        answer({});
        return;
    }
    if (action == "tab-placement-release"sv) {
        auto& ui = test_uis().ensure(view.view_id());
        if (!json.is_empty()) {
            auto tab_id = json.to_number<u64>();
            if (!tab_id.has_value()) {
                answer("The tab ID is not a number"_string);
                return;
            }
            // NB: The tab is placed once it leaves the list, as placing it can run the calls that wait for it.
            auto index = ui.held_tabs.find_first_index_if([&](auto const& tab) { return tab && tab->view_id() == *tab_id; });
            if (!index.has_value()) {
                answer("The tab is not held"_string);
                return;
            }
            place_opened_tab(ui.held_tabs.take(*index));
            answer({});
            return;
        }
        ui.holds_tab_placement = false;
        for (auto const& tab : exchange(ui.held_tabs, {}))
            place_opened_tab(tab);
        answer({});
        return;
    }
    if (action == "window-request"sv) {
        auto& ui = test_uis().ensure(view.view_id());
        if (ui.waiting)
            answer("The page waits for a request already"_string);
        else if (!ui.requests.is_empty())
            answer(ui.requests.take_first());
        else
            ui.waiting = move(answer);
        return;
    }
    // NB: A test answers only the requests for its own windows.
    auto parsed = JsonValue::from_string(json);
    if (parsed.is_error() || !parsed.value().is_object()) {
        answer("The answer is not an object"_string);
        return;
    }
    auto const& object = parsed.value().as_object();
    auto request_id = object.get_u64("id"sv).value_or(0);
    auto pending = test_uis().ensure(view.view_id()).pending.take(request_id);
    if (!pending.has_value()) {
        answer("There is no such request"_string);
        return;
    }
    Optional<String> error;
    if (auto text = object.get_string("error"sv); text.has_value())
        error = *text;
    (*pending)(move(error), object.get_u64("window"sv));
    answer({});
}

Optional<ViewImplementation&> active_tab_of(u64 window_id)
{
    for (auto const& placed : placed_tab_views()) {
        if (placed.placement.window_id == window_id && placed.placement.active)
            return *placed.view;
    }
    return {};
}

Optional<u64> window_key_of(u64 window_id)
{
    auto key = FFI::web_extensions_window_model_key_of(&window_model(), window_id);
    return key ? Optional<u64> { key } : Optional<u64> {};
}

Optional<u64> window_key_for(Extension const& extension, u64 window_id)
{
    auto key = FFI::web_extensions_window_model_visible_key_of(&window_model(), window_id, extension.may_run_in(IsPrivate::Yes));
    return key ? Optional<u64> { key } : Optional<u64> {};
}

Optional<u64> focused_window()
{
    auto window_id = FFI::web_extensions_window_model_focused_window(&window_model());
    return window_id != 0 ? Optional<u64> { window_id } : Optional<u64> {};
}

Optional<u64> window_id_of(ViewImplementation const& view)
{
    if (view.extension_sidebar_window().has_value())
        return view.extension_sidebar_window();
    if (view.is_extension_background_page()) {
        if (Application::web_content_options().is_test_mode == IsTestMode::Yes) {
            if (auto window = last_focused_window_for_testing(view); window.has_value())
                return window;
        }
        return last_focused_window(background_page_may_be_private(view));
    }
    // NB: A popup is in the window of the tab that it opened for.
    if (view.is_extension_popup()) {
        auto owner = view.owner_view_id().has_value() ? ViewImplementation::find_view_by_id(*view.owner_view_id()) : Optional<ViewImplementation&> {};
        return owner.has_value() ? window_id_of(*owner) : Optional<u64> {};
    }
    if (auto placement = placement_of(view); placement.has_value())
        return placement->window_id;
    return {};
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/onCreated
void view_did_open(ViewImplementation& view)
{
    // NB: The UI can report the tab, and send clicks for it, before the event loop gets to a deferred call.
    if (has_ui()) {
        place_opened_tab(view.make_weak_ptr());
        return;
    }
    // NB: Without a UI, the tab gets its place at once, and extensions hear of it, so whatever opens it finishes first.
    Core::deferred_invoke([weak_view = view.make_weak_ptr()] {
        if (!weak_view)
            return;
        for (auto const& [test_view_id, ui] : test_uis()) {
            if (any_of(ui.held_tabs, [&](auto const& tab) { return tab.ptr() == weak_view.ptr(); }))
                return;
        }
        place_opened_tab(weak_view);
    });
}

static void place_opened_tab(WeakPtr<ViewImplementation> const& view)
{
    if (!view || !is_tab(*view))
        return;
    Vector<FFI::FfiPlacementEvent> events;
    FFI::web_extensions_window_model_tab_opened(&window_model(), view->view_id(), view->is_private() == IsPrivate::Yes, has_ui(), now_in_milliseconds(), &events, collect_placement_event);
    placement_did_change(move(events));
}

void view_did_open_from(ViewImplementation const& opener, ViewImplementation& view)
{
    if (auto ui = test_uis().find(opener.view_id()); ui != test_uis().end() && ui->value.holds_tab_placement)
        ui->value.held_tabs.append(view.make_weak_ptr());
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/onUpdated
// The view whose changes extensions hear of once they are all made.
static Optional<u64> s_view_being_changed;

void change_view(ViewImplementation const& view, Function<void()> const& callback)
{
    {
        TemporaryChange being_changed { s_view_being_changed, Optional<u64> { view.view_id() } };
        callback();
    }
    view_did_change(view);
}

static void fire_tab_updated(ViewImplementation const& view, ExtensionTabChanges const& changes)
{
    if (auto tab = tab_of(view); tab.has_value()) {
        fire(Event::Updated, view.is_private(), "tabs.onUpdated"_string, [&](Extension const& extension) {
            return extension.tab_updated_event_arguments(*tab, changes);
        });
    }
}

static void send_changed_openers()
{
    // Looking up the updated tab needs the window model again.
    Vector<u64> changed;
    FFI::web_extensions_window_model_take_opener_changes(&window_model(), &changed, [](void* context, u64 tab_id) {
        static_cast<Vector<u64>*>(context)->append(tab_id);
    });
    for (auto tab_id : changed) {
        if (auto view = ViewImplementation::find_view_by_id(tab_id); view.has_value())
            fire_tab_updated(*view, { .opener = true });
    }
}

void view_did_change(ViewImplementation const& view)
{
    if (!s_an_extension_is_loaded || s_view_being_changed == view.view_id())
        return;
    // NB: A view that is not done being made yet changes nothing that extensions know of.
    auto previous = tab_states().get(view.view_id());
    if (!previous.has_value() || !is_tab(view))
        return;
    auto state = state_of(view);
    ExtensionTabChanges changes {
        .status = state.loading != previous->loading,
        .url = state.url != previous->url,
        .title = state.title != previous->title,
        .favicon_url = state.favicon_url != previous->favicon_url,
        .pinned = state.pinned != previous->pinned,
        .audible = state.audible != previous->audible,
        .muted = state.muted != previous->muted,
        .discarded = state.discarded != previous->discarded,
        .auto_discardable = state.auto_discardable != previous->auto_discardable,
        .sharing_state = state.sharing_state != previous->sharing_state,
    };
    auto old_zoom = previous->zoom;
    auto new_zoom = state.zoom;
    bool zoom_changed = old_zoom != new_zoom || previous->zoom_is_per_tab != state.zoom_is_per_tab;
    if (changes.is_empty() && !zoom_changed)
        return;
    tab_states().set(view.view_id(), move(state));
    if (changes.url && tab_url_changed(view, url_of(view)))
        Application::the().extensions_did_change();
    if (listening_documents().is_empty())
        return;
    if (!changes.is_empty())
        fire_tab_updated(view, changes);
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/onZoomChange
    if (zoom_changed) {
        auto scope = view.zoom_is_per_tab() ? "per-tab"sv : "per-origin"sv;
        auto arguments = MUST(String::formatted("[{{\"tabId\":{},\"oldZoomFactor\":{},\"newZoomFactor\":{},\"zoomSettings\":{{\"mode\":\"automatic\",\"scope\":\"{}\",\"defaultZoomFactor\":{}}}}}]", view.view_id(), old_zoom, new_zoom, scope, Application::settings().zoom_for_host({}, IsPrivate::No)));
        fire(Event::ZoomChange, view.is_private(), "tabs.onZoomChange"_string, [&](Extension const&) -> Optional<String> {
            return arguments;
        });
    }
}

// The calls of tabs.create() and tabs.update() that wait for their tab to be in a window, and to be the tab that the
// window shows if they ask for that.
struct AwaitedTab {
    WeakPtr<ViewImplementation> view;
    bool needs_activation { false };
    Function<void(Optional<ViewImplementation const&>)> callback;
};

static Vector<AwaitedTab>& awaited_tabs()
{
    static NeverDestroyed<Vector<AwaitedTab>> tabs;
    return *tabs;
}

// NB: The UI puts a tab in a window, and makes it the tab that the window shows, after the Hub asks it to, so a call
//     that waits for that answers once the UI reported it, or once the tab goes away, as when the UI could not do it. A
//     view that the UI cannot make current, as in a browser without a UI, is as current as it gets already.
static bool is_ready(ViewImplementation const& view, bool needs_activation)
{
    auto placement = placement_of(view);
    if (!placement.has_value())
        return false;
    return !needs_activation || placement->active || !view.on_activate_tab;
}

// A call can wait for particular tabs to be placed or gone, for the UI to report its initial windows,
// or for the last tab of a closing window to go away.
struct PlacementWaiter {
    enum class TabChange : u8 {
        Placement,
        Removal,
    };

    Vector<WeakPtr<ViewImplementation>> views;
    RefPtr<WebContentPage> page;
    Function<void()> callback;
    Optional<String> startup_extension_uuid {};
    Optional<u64> closing_window_key {};
    TabChange tab_change { TabChange::Placement };
};

// NB: A page may name tabs that are not placed yet in a loop, so the Hub holds a bounded number of its calls.
static constexpr size_t max_placement_waiters_per_page = 64;
static constexpr size_t max_placement_waiters = 1024;

static Vector<PlacementWaiter>& placement_waiters()
{
    static NeverDestroyed<Vector<PlacementWaiter>> waiters;
    return *waiters;
}

// A close can take effect as soon as a page approves. Reserve its place before
// asking, so that another call cannot fill the queue after some tabs have closed.
static Vector<WebContentPage const*>& pending_removals()
{
    static NeverDestroyed<Vector<WebContentPage const*>> removals;
    return *removals;
}

static void settle_awaited_tabs(Optional<u64> closing_view_id)
{
    auto& tabs = awaited_tabs();
    for (size_t i = 0; i < tabs.size();) {
        auto& awaited = tabs[i];
        if (awaited.view && awaited.view->view_id() != closing_view_id && !is_ready(*awaited.view, awaited.needs_activation)) {
            ++i;
            continue;
        }
        auto finished = tabs.take(i);
        // NB: A closing view is being destroyed already, so a call hears that its tab is gone.
        if (finished.view && finished.view->view_id() != closing_view_id)
            finished.callback(*finished.view);
        else
            finished.callback({});
    }

    auto& waiters = placement_waiters();
    for (size_t i = 0; i < waiters.size();) {
        auto is_waiting_for = [&](auto const& view) {
            // The first pass of view_will_close() precedes the tab's removal from the model.
            if (waiters[i].tab_change == PlacementWaiter::TabChange::Removal)
                return closing_view_id.has_value() || (view && placement_of(*view).has_value());
            return view && view->view_id() != closing_view_id && !placement_of(*view).has_value();
        };
        auto closing_window = waiters[i].closing_window_key;
        if (closing_window.has_value() && !FFI::web_extensions_window_model_takes_reports_of(&window_model(), *closing_window)) {
            ++i;
            continue;
        }
        auto const& startup = waiters[i].startup_extension_uuid;
        if ((startup.has_value() && ui_is_starting_for(*startup)) || any_of(waiters[i].views, is_waiting_for)) {
            ++i;
            continue;
        }
        // NB: A call may change the placement of tabs itself, so it runs once the change that settled it is recorded,
        //     and extensions hear of that change first.
        Core::deferred_invoke(waiters.take(i).callback);
    }
}

static bool can_wait_for_placement(WebContentPage const& page)
{
    auto& waiters = placement_waiters();
    if (waiters.size() + pending_removals().size() >= max_placement_waiters)
        return false;
    size_t waiters_of_page = 0;
    for (auto const& waiter : waiters) {
        if (waiter.page == &page)
            ++waiters_of_page;
    }
    for (auto* pending : pending_removals()) {
        if (pending == &page)
            ++waiters_of_page;
    }
    return waiters_of_page < max_placement_waiters_per_page;
}

// Calls the callback once each tab with one of the IDs is placed or gone, if each is a tab that is not placed yet, and
// the page may have one more call wait. Returns whether it waits.
bool when_placed(WebContentPage& page, ReadonlySpan<u64> tab_ids, Function<void()>&& callback)
{
    if (tab_ids.is_empty())
        return false;
    Vector<WeakPtr<ViewImplementation>> views;
    views.ensure_capacity(tab_ids.size());
    for (auto tab_id : tab_ids) {
        auto view = ViewImplementation::find_view_by_id(tab_id);
        if (!view.has_value() || !is_tab(*view) || placement_of(*view).has_value())
            return false;
        views.unchecked_append(view->make_weak_ptr());
    }
    if (!can_wait_for_placement(page))
        return false;
    placement_waiters().append({ move(views), page, move(callback), {} });
    return true;
}

static void when_ready(ViewImplementation& view, bool needs_activation, Function<void(Optional<ViewImplementation const&>)> callback)
{
    if (is_ready(view, needs_activation)) {
        callback(view);
        return;
    }
    awaited_tabs().append({ view.make_weak_ptr(), needs_activation, move(callback) });
}

void when_tab_placed(u64 tab_id, Function<void(ViewImplementation const*)> callback)
{
    auto view = ViewImplementation::find_view_by_id(tab_id);
    if (!view.has_value() || !is_tab(*view)) {
        callback(nullptr);
        return;
    }
    when_ready(*view, false, [callback = move(callback)](Optional<ViewImplementation const&> view) {
        callback(view.ptr());
    });
}

void view_did_become_active(ViewImplementation const& view)
{
    if (s_an_extension_is_loaded)
        ExtensionActions::tab_did_become_shown(view.view_id());
}

void reset_test_ui_for_testing(ViewImplementation const& view)
{
    test_ui_did_close(view.view_id());
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/onRemoved
// NB: The tab was where extensions last heard it was, which the window model keeps for it.
void view_will_close(ViewImplementation const& view)
{
    // A duplicate may already have session values even if it closes before the UI reports it.
    if (is_tab(view) && Application::has_extension_registry()) {
        for (auto const& extension : Application::extension_registry().extensions())
            extension->tab_did_change(view.view_id(), {});
    }
    settle_awaited_tabs(view.view_id());
    test_ui_did_close(view.view_id());
    Vector<FFI::FfiPlacementEvent> events;
    FFI::web_extensions_window_model_tab_closed(&window_model(), view.view_id(), has_ui(), now_in_milliseconds(), &events, collect_placement_event);
    placement_did_change(move(events), DeliverEvents::Later);
}

Vector<u64> tab_ids_of(Extension const& extension)
{
    Vector<u64> ids;
    for (auto const& placed : placed_tab_views()) {
        if (extension.may_run_in(placed.view->is_private()))
            ids.append(placed.view->view_id());
    }
    return ids;
}

// All the tabs of a window agree on its privacy. The active tab may lie beyond
// the number of tabs that fit in a window report.
Optional<IsPrivate> window_privacy(u64 window_id)
{
    for (auto const& placed : placed_tab_views()) {
        if (placed.placement.window_id == window_id)
            return placed.view->is_private();
    }
    return {};
}

Vector<u64> window_ids(IsPrivate is_private)
{
    Vector<u64> ids;
    // placed_tab_views() groups the tabs of each window together.
    for (auto const& placed : placed_tab_views()) {
        auto id = placed.placement.window_id;
        if (placed.view->is_private() == is_private && (ids.is_empty() || ids.last() != id))
            ids.append(id);
    }
    return ids;
}

Vector<u64> tab_ids(IsPrivate is_private)
{
    Vector<u64> ids;
    for (auto const& placed : placed_tab_views()) {
        if (placed.view->is_private() == is_private)
            ids.append(placed.view->view_id());
    }
    return ids;
}

static ErrorOr<void, String> open_settings_page(URL::URL const& url, Optional<ViewImplementation&> opener)
{
    // NB: The call answers once the UI was asked to show the tab, as another tab may be shown before this one is.
    // NB: The tab may be the current tab of a window behind the one that the user asked from, which comes forward too.
    auto show = [](ViewImplementation& view) {
        if (view.on_activate_tab_and_window)
            view.on_activate_tab_and_window();
    };
    // INTEROP: Show a tab that already has the settings page open.
    // NB: That is any tab, also one that the UI did not report in a window yet, as one opened by the call before.
    // NB: Only a tab as private as the opener counts, so that the settings page never brings another kind of window
    //     forward.
    auto is_private = opener.has_value() ? opener->is_private() : IsPrivate::No;
    // An options page can change its own fragment. On about:extensions it identifies the section to focus.
    auto shortcuts = url.equals(URL::about_extensions(), URL::ExcludeFragment::Yes);
    Optional<ViewImplementation&> showing;
    ViewImplementation::for_each_view([&](ViewImplementation& view) {
        if (!is_tab(view) || view.is_private() != is_private || !view.url().equals(url, URL::ExcludeFragment::Yes))
            return IterationDecision::Continue;
        showing = view;
        return IterationDecision::Break;
    });
    if (showing.has_value()) {
        if (shortcuts && showing->url() != url) {
            showing->load_for_extension(url);
        } else if (shortcuts && showing->has_traversable()) {
            // The same fragment won't fire hashchange. Focus the editor without losing drafts.
            if (auto page = showing->traversable().display_page()) {
                if (auto* ui = as_if<ExtensionsUI>(page->web_ui().ptr()))
                    ui->focus_shortcuts(url.serialize());
            }
        }
        show(*showing);
        return {};
    }
    // NB: The tab that was opened for the settings page shows about:blank until it loads the page, and also once
    //     something navigates it there. It loads the settings page again, so that it never stays blank.
    // A private tab can be loading the same URL while a normal tab is still blank.
    using Tabs = HashMap<String, WeakPtr<ViewImplementation>>;
    static NeverDestroyed<Tabs> normal_tabs;
    static NeverDestroyed<Tabs> private_tabs;
    auto& opened_tabs = is_private == IsPrivate::Yes ? *private_tabs : *normal_tabs;
    auto key = url.serialize(URL::ExcludeFragment::Yes);
    if (auto opened = opened_tabs.get(key).value_or(nullptr); opened && opened->url() == URL::about_blank() && is_tab(*opened) && opened->is_private() == is_private) {
        opened->load_for_extension(url);
        show(*opened);
        return {};
    }
    auto view = opener.has_value() ? opener->open_blank_new_tab_for_extension(Web::HTML::ActivateTab::Yes, is_private) : Optional<ViewImplementation&> {};
    if (!view.has_value())
        return "The tab could not be opened"_string;
    opened_tabs.set(move(key), view->make_weak_ptr());
    view->load_from_browser_ui(url);
    show(*view);
    return {};
}

ErrorOr<void, String> open_options_page(Extension const& extension, Optional<ViewImplementation&> opener)
{
    auto url = extension.options_url();
    if (!url.has_value())
        return "The extension has no options page"_string;
    return open_settings_page(*url, opener);
}

ErrorOr<void, String> open_shortcut_settings(Extension const& extension, Optional<ViewImplementation&> opener)
{
    auto url = URL::about_extensions();
    auto fragment = MUST(String::formatted("shortcuts/{}", URL::percent_encode(extension.id(), URL::PercentEncodeSet::Component)));
    url.set_fragment(fragment);
    return open_settings_page(url, opener);
}

Optional<String> tab_json(Extension const& extension, ViewImplementation const& view)
{
    auto tab = is_tab_of(extension, view) ? tab_of(view) : Optional<ExtensionTab> {};
    if (!tab.has_value())
        return {};
    return extension.tab_json(*tab);
}

static ExtensionTabsAction get_window(Extension const& extension, u64 window_id, bool populate)
{
    auto arguments = MUST(String::formatted("[{},{{\"populate\":{}}}]", window_id, populate));
    return extension.handle_tabs_request("windows.get"sv, arguments, placed_tabs(), window_model(), {});
}

Optional<String> window_json_for_key(Extension const& extension, u64 window_key)
{
    auto id = FFI::web_extensions_window_model_window_with_key(&window_model(), window_key);
    if (!id)
        return {};
    auto action = get_window(extension, id, true);
    if (action.kind != ExtensionTabsAction::Kind::Result)
        return {};
    return move(action.string);
}

Optional<String> tab_json_of_page(Extension const& extension, WebContentPage const& page)
{
    if (!page.has_traversable())
        return {};
    auto view = page.traversable().view();
    if (!view.has_value() || !is_tab(*view))
        return {};
    return tab_json(extension, *view);
}

// NB: A tab that extensions never heard of is none that they see yet.
static Optional<u64> tab_with_view_id(Optional<u64> view_id)
{
    if (!view_id.has_value())
        return {};
    auto view = ViewImplementation::find_view_by_id(*view_id);
    if (!view.has_value() || !is_tab(*view) || !placement_of(*view).has_value())
        return {};
    return view_id;
}

Optional<u64> tab_of_page(WebContentPage const& page)
{
    auto const* view = page.view_if_exists();
    return view ? tab_with_view_id(view->owner_view_id().value_or(view->view_id())) : Optional<u64> {};
}

Optional<u64> tab_of_request(int client_id, Optional<u64> page_id)
{
    Optional<u64> view_id;
    bool client_is_of_a_process = false;
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (!client.request_server_site_bindings().has_client(client_id))
            return IterationDecision::Continue;
        client_is_of_a_process = true;
        if (auto* page = page_id.has_value() ? client.page(*page_id) : nullptr) {
            if (auto const* view = page->view_if_exists())
                view_id = view->owner_view_id().value_or(view->view_id());
        }
        return IterationDecision::Break;
    });
    if (!client_is_of_a_process) {
        if (auto const* document = WorkerAgentManager::the().owner_document_of_request_server_client(client_id))
            return document->host() && document->host()->is_open() ? tab_of_page(*document->host()) : Optional<u64> {};
        Application::request_server_manager().for_each_instance([&](RequestServerInstance& instance) {
            if (!instance.has_navigation_client(client_id))
                return IterationDecision::Continue;
            view_id = instance.navigation_client_performance_owner(client_id);
            return IterationDecision::Break;
        });
    }
    return tab_with_view_id(view_id);
}

// tabs.onCreated.addListener() and the others tell the Hub which events of the namespace the document listens to, with
// the name of the event as their argument.
static ErrorOr<void, String> listen(Web::HTML::CrossProcessId document_id, StringView namespace_name, bool listens, StringView arguments_json)
{
    auto arguments = JsonValue::from_string(arguments_json);
    if (arguments.is_error() || !arguments.value().is_array() || arguments.value().as_array().size() != 1 || !arguments.value().as_array().at(0).is_string())
        return "The arguments are not the name of an event"_string;
    auto event = event_named(MUST(String::formatted("{}.{}", namespace_name, arguments.value().as_array().at(0).as_string())));
    if (!event.has_value())
        return "There is no such event"_string;

    auto& documents = listening_documents();
    if (listens) {
        // NB: The documents that are gone listen to nothing.
        HashTable<Web::HTML::CrossProcessId> live_documents;
        for (auto const& extension : Application::extension_registry().extensions()) {
            WebContentPage::for_each_extension_document(*extension, [&](WebContentPage&, Web::HTML::CrossProcessId id) { live_documents.set(id); }, WebContentPage::IncludeDocumentsToCommit::Yes);
        }
        documents.remove_all_matching([&](auto const& id, auto const&) { return !live_documents.contains(id); });
        documents.ensure(document_id, [] { return 0; }) |= to_underlying(*event);
    } else if (auto events = documents.get(document_id); events.has_value()) {
        auto remaining = *events & ~to_underlying(*event);
        if (remaining == 0)
            documents.remove(document_id);
        else
            documents.set(document_id, remaining);
    }
    return {};
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/remove
// Check whether a tab may close, over each document of the tab in whichever process hosts it, with one prompt
// for all of them. The tab closes once the calls that wait for the check heard its answer.
class TabCloseCheck : public RefCounted<TabCloseCheck> {
public:
    using OnAnswer = Function<void(bool closes)>;

    static void run(ViewImplementation& view, OnAnswer on_answer)
    {
        // NB: Another call that removes the tab waits for the same check, so that the pages are asked once.
        if (auto check = running_checks().get(view.view_id()); check.has_value()) {
            (*check)->m_waiters.append(move(on_answer));
            return;
        }
        auto check = adopt_ref(*new TabCloseCheck(view));
        check->m_waiters.append(move(on_answer));
        running_checks().set(view.view_id(), check.ptr());
        check->start();
    }

    static bool confirm(ViewImplementation& view)
    {
        auto check = running_checks().get(view.view_id());
        if (!check.has_value() || (*check)->m_view.ptr() != &view || (*check)->m_approved_documents.is_empty())
            return false;
        auto& traversable = view.traversable();
        if (traversable.has_open_dialog() || traversable.active_document_ids() != (*check)->m_approved_documents)
            return false;

        // The UI is about to remove this tab. Commit the close on the Hub's event loop
        // before another navigation can replace the documents that agreed to close.
        auto self = NonnullRefPtr { **check };
        self->notify_waiters(true);
        if (view.page().is_open())
            view.prepare_for_close_without_prompting()();
        return true;
    }

    ~TabCloseCheck()
    {
        if (auto check = running_checks().get(m_view_id); check.has_value() && *check == this)
            running_checks().remove(m_view_id);
        if (m_waiters.is_empty())
            return;
        // NB: The tab went away with the question to its pages, so it is closed.
        Core::deferred_invoke([waiters = move(m_waiters)] mutable {
            for (auto& waiter : waiters)
                waiter(true);
        });
    }

private:
    explicit TabCloseCheck(ViewImplementation& view)
        : m_view(view.make_weak_ptr())
        , m_view_id(view.view_id())
    {
    }

    static HashMap<u64, TabCloseCheck*>& running_checks()
    {
        static NeverDestroyed<HashMap<u64, TabCloseCheck*>> checks;
        return *checks;
    }

    void start()
    {
        m_view->end_extension_discard();
        auto& traversable = m_view->traversable();
        // NB: A tab that shows a dialog, or whose pages are asked whether they may unload by a check that can prompt,
        //     stays open, as the user decides about it already. Only a page that reported a beforeunload handler can
        //     prompt in such a check, so a fresh tab whose first page runs the check of its navigation is not busy.
        if (traversable.has_open_dialog()) {
            answer(false);
            return;
        }
        if (traversable.is_checking_if_unloading_is_canceled()) {
            auto can_prompt = false;
            traversable.for_each_hosting_page([&](WebContentPage& page) {
                if (page.has_reported_beforeunload_handler())
                    can_prompt = true;
            });
            if (can_prompt) {
                answer(false);
                return;
            }
        }

        traversable.request_close_preflight([self = NonnullRefPtr { *this }, documents = traversable.active_document_ids()](bool approved) mutable {
            if (!self->m_view) {
                self->answer(true);
                return;
            }
            if (!approved || !self->m_view->has_traversable()) {
                self->answer(false);
                return;
            }
            auto& current = self->m_view->traversable();
            if (current.active_document().id() != documents.first()) {
                self->start();
                return;
            }
            // A dialog can open after we asked and keep the page from answering
            // until the check times out. A handler can also change the frames.
            // Don't close the dialog or a new frame we haven't asked.
            if (current.has_open_dialog() || current.active_document_ids() != documents) {
                self->answer(false);
                return;
            }
            self->m_approved_documents = move(documents);
            self->answer(true);
        });
    }

    void answer(bool closes)
    {
        // Closing the last tab can still require the user's consent to stop downloads.
        // Leave the page alone until the UI has actually agreed to remove its tab.
        if (closes && m_view && *s_ui_window_request_handler) {
            WindowRequest request;
            request.kind = WindowRequest::Kind::RemoveTab;
            request.view_id = m_view_id;
            (*s_ui_window_request_handler)(request, [self = NonnullRefPtr { *this }](Optional<String>, Optional<u64>) {
                // If the UI committed the close, confirm() already answered the waiters.
                if (!self->m_waiters.is_empty())
                    self->notify_waiters(!self->m_view);
            });
            return;
        }
        notify_waiters(closes);
        if (closes && m_view)
            close_tab(*m_view);
    }

    void notify_waiters(bool closes)
    {
        running_checks().remove(m_view_id);
        auto waiters = move(m_waiters);
        for (auto& waiter : waiters)
            waiter(closes);
    }

    WeakPtr<ViewImplementation> m_view;
    u64 m_view_id { 0 };
    Vector<OnAnswer> m_waiters;
    Vector<Web::HTML::CrossProcessId> m_approved_documents;
};

void request_tab_close(ViewImplementation& view, Function<void(bool closed)> on_complete)
{
    TabCloseCheck::run(view, move(on_complete));
}

bool confirm_tab_close(ViewImplementation& view)
{
    return TabCloseCheck::confirm(view);
}

struct PendingCall;
static void place_created_tab(NonnullRefPtr<PendingCall> const&, u64 view_id, u64 window_key, bool pinned, Optional<u32> index);

// A call that answers once the UI did what it asked for.
struct PendingCall : public RefCounted<PendingCall> {
    PendingCall(WebContentPage& page, Extension const& extension, Web::HTML::CrossProcessId document_id, ExtensionAPIReply reply)
        : page(page)
        , extension(extension)
        , document_id(document_id)
        , reply(move(reply))
    {
    }

    NonnullRefPtr<WebContentPage> page;
    NonnullRefPtr<Extension const> extension;
    Web::HTML::CrossProcessId document_id;
    ExtensionAPIReply reply;

    ~PendingCall()
    {
        release_removal_slot();
    }

    void respond(Optional<String> error, Optional<String> json = {}) const
    {
        reply(error, json);
    }

    bool reserve_removal_slot()
    {
        if (!can_wait_for_placement(page)) {
            respond("Too many calls waiting for tabs to close"_string);
            return false;
        }
        pending_removals().append(page.ptr());
        m_reserved_removal_slot = true;
        return true;
    }

    void release_removal_slot()
    {
        if (exchange(m_reserved_removal_slot, false))
            VERIFY(pending_removals().remove_first_matching([&](auto* pending) { return pending == page.ptr(); }));
    }

    // Answers with the tab, or, if it closed before extensions heard of it, with that.
    void answer_with_tab(ViewImplementation const& view) const
    {
        if (auto json = tab_json(extension, view); json.has_value())
            respond({}, json.release_value());
        else
            answer_that_tab_is_gone(view.view_id());
    }

    void answer_that_tab_is_gone(u64 tab_id) const
    {
        respond(MUST(String::formatted("Invalid tab ID: {}", tab_id)));
    }

    // Answers with the window, as windows.get() describes it, with its tabs if `populate`.
    void answer_with_window(u64 window_id, bool populate) const
    {
        auto action = get_window(*extension, window_id, populate);
        if (action.kind == ExtensionTabsAction::Kind::Result)
            respond({}, move(action.string));
        else
            respond(move(action.string));
    }

private:
    bool m_reserved_removal_slot { false };
};

static ErrorOr<String> encode_tab_image(Gfx::Bitmap const& bitmap, Optional<u8> jpeg_quality, double scale)
{
    auto width = bitmap.width() * scale;
    auto height = bitmap.height() * scale;
    if (!(width >= 1 && width <= Web::maximum_screenshot_dimension && height >= 1 && height <= Web::maximum_screenshot_dimension
            && width * height <= Web::maximum_tab_capture_pixels))
        return Error::from_string_literal("Invalid capture size");
    auto canvas = TRY(Web::scale_screenshot(bitmap, { static_cast<int>(width), static_cast<int>(height) }));
    auto encoded = TRY(Web::encode_screenshot_as_base64(*canvas, jpeg_quality));
    if (encoded.bytes().size() > 32 * MiB)
        return Error::from_string_literal("Tab image is too large");

    auto mime = jpeg_quality.has_value() ? "image/jpeg"sv : "image/png"sv;
    return String::formatted("\"data:{};base64,{}\"", mime, encoded);
}

struct PendingTabCapture : public RefCounted<PendingTabCapture>
    , public Weakable<PendingTabCapture> {
    static RefPtr<PendingTabCapture> try_create(String const& extension_id)
    {
        auto& count = counts().ensure(extension_id);
        if (count >= 4)
            return {};
        ++count;
        return adopt_ref(*new PendingTabCapture(extension_id));
    }

    ~PendingTabCapture()
    {
        if (--counts().find(extension_id)->value == 0)
            counts().remove(extension_id);
    }

    static constexpr auto timeout = AK::Duration::from_seconds(15);
    String extension_id;
    Compositing::ScreenshotRequestId request_id { 0 };
    MonotonicTime deadline = MonotonicTime::now() + timeout;
    NonnullRefPtr<Core::Timer> timer = Core::Timer::create_single_shot(timeout, {});
    Function<void(Optional<String>)> finish;
    Optional<u8> jpeg_quality;
    double scale { 1 };

    void fail()
    {
        auto protect = NonnullRefPtr { *this };
        Application::the().cancel_screenshot(request_id);
        complete({});
    }

    void encode(Gfx::ShareableBitmap frame)
    {
        captures_being_encoded().set(request_id, *this);
        Threading::ThreadPool::the().submit([frame = move(frame), jpeg_quality = jpeg_quality, scale = scale, deadline = deadline, event_loop = Core::EventLoop::current_weak(), request_id = request_id] mutable {
            Optional<String> result;
            if (MonotonicTime::now() < deadline) {
                if (auto encoded = encode_tab_image(*frame.bitmap(), jpeg_quality, scale); !encoded.is_error())
                    result = encoded.release_value();
            }
            frame = {};
            event_loop->deferred_invoke([request_id, result = move(result)] mutable {
                if (auto capture = captures_being_encoded().take(request_id); capture.has_value())
                    (*capture)->complete(move(result));
            });
        });
    }

private:
    explicit PendingTabCapture(String const& id)
        : extension_id(id)
    {
    }

    // Keep each bitmap charged to its extension even if the call times out or
    // the extension reloads while the encoder still owns the bitmap.
    static HashMap<String, size_t>& counts()
    {
        static NeverDestroyed<HashMap<String, size_t>> counts;
        return *counts;
    }

    static HashMap<Compositing::ScreenshotRequestId, NonnullRefPtr<PendingTabCapture>>& captures_being_encoded()
    {
        static NeverDestroyed<HashMap<Compositing::ScreenshotRequestId, NonnullRefPtr<PendingTabCapture>>> captures;
        return *captures;
    }

    void complete(Optional<String> result)
    {
        timer->stop();
        // A busy event loop can deliver a late result before dispatching the expired timer.
        if (result.has_value() && MonotonicTime::now() >= deadline)
            result.clear();
        if (auto callback = move(finish))
            callback(move(result));
    }
};

// Ask for a fresh frame of this document. The backing store can still display the previous page
// during a navigation, and a background tab may not have a backing store at all.
static void capture_tab(NonnullRefPtr<PendingCall> const& call, ViewImplementation& tab, bool visible_only, ExtensionTabsAction const& action)
{
    if (tab.is_discarded()) {
        call->respond("Cannot capture a discarded tab"_string);
        return;
    }
    if (!call->extension->may_capture_tab(tab, visible_only)) {
        call->respond(visible_only ? "Missing activeTab permission"_string : "Missing <all_urls> permission"_string);
        return;
    }
    if (!tab.page().is_open()) {
        call->respond("Cannot capture a tab without a page"_string);
        return;
    }

    // Bound the number of framebuffers waiting for the compositor or the image encoder.
    auto capture = PendingTabCapture::try_create(call->extension->id());
    if (!capture) {
        call->respond("Too many pending tab captures"_string);
        return;
    }
    // Only an explicit document crop can show an area outside the viewport.
    Optional<Gfx::IntSize> required_viewport_size;
    Optional<u64> required_viewport_generation;
    if (!action.capture_rect.has_value()) {
        required_viewport_size = tab.viewport_size().to_type<int>();
        required_viewport_generation = tab.viewport_generation();
    }
    auto document_id = tab.traversable().active_document().id();
    capture->finish = [call, tab = tab.make_weak_ptr(), document_id, visible_only, required_viewport_generation](Optional<String> result) {
        // The tab, its document, the viewport and the permissions may have changed during capture.
        if (!tab || !tab->has_traversable() || tab->traversable().active_document().id() != document_id
            || (required_viewport_generation.has_value() && tab->viewport_generation() != *required_viewport_generation)
            || !call->extension->may_capture_tab(*tab, visible_only) || !result.has_value()) {
            call->respond("The tab could not be captured"_string);
            return;
        }
        call->respond({}, move(result));
    };
    // The compositor gives device pixels. An explicit scale replaces the device scale factor.
    capture->scale = action.capture_scale == 0 ? 1.0 : max(0.05, action.capture_scale) / tab.device_pixel_ratio();
    capture->jpeg_quality = action.jpeg_quality;
    auto encode_frame = [capture](Optional<Gfx::ShareableBitmap> frame) {
        if (!frame.has_value() || !frame->bitmap()) {
            capture->fail();
            return;
        }
        capture->encode(frame.release_value());
    };
    capture->request_id = Application::the().request_screenshot(tab.page(), move(encode_frame), tab.page().compositor_context_id(), required_viewport_size);
    capture->timer->on_timeout = [weak_capture = capture->make_weak_ptr()] {
        if (weak_capture)
            weak_capture->fail();
    };
    capture->timer->start();
    tab.page().async_take_tab_screenshot(capture->request_id, document_id, action.capture_rect);
}

// Has the UI of the window pin the tab that tabs.create() opened, then move it to the index, and answers with the tab.
static void place_created_tab(NonnullRefPtr<PendingCall> const& call, u64 view_id, u64 window_key, bool pinned, Optional<u32> index)
{
    // NB: The tab is open even if the UI could not pin or move it, so the call answers with the tab as it stands, and
    //     the extension does not open it again.
    auto answer = [call, view_id](Optional<String>) {
        if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
            call->answer_with_tab(*view);
        else
            call->respond(MUST(String::formatted("Invalid tab ID: {}", view_id)));
    };
    auto move_tab = [view_id, window_key, index, answer](Optional<String> error, Optional<u64>) mutable {
        if (error.has_value() || !index.has_value()) {
            answer({});
            return;
        }
        WindowRequest request;
        request.kind = WindowRequest::Kind::MoveTabs;
        // NB: The strip may have changed since the call, such as by another tab that a call opened, so the index
        //     becomes a position in it only now.
        request.moves.append({ view_id, window_key, FFI::web_extensions_window_model_strip_position(&window_model(), view_id, window_key, *index) });
        send_window_request(window_key, move(request), [answer = move(answer)](Optional<String> error, Optional<u64>) { answer(move(error)); });
    };
    if (!pinned) {
        move_tab({}, {});
        return;
    }
    WindowRequest request;
    request.kind = WindowRequest::Kind::SetTabPinned;
    request.view_id = view_id;
    request.pinned = true;
    send_window_request(window_key, move(request), move(move_tab));
}

// A call of tabs.remove(). The tab of the page that made the call is checked last, so that the call answers before
// that tab closes.
class TabRemoval : public RefCounted<TabRemoval> {
public:
    TabRemoval(NonnullRefPtr<PendingCall> call, WeakPtr<ViewImplementation> sender_tab)
        : m_call(move(call))
        , m_sender_tab(move(sender_tab))
    {
    }

    void check(ViewImplementation& view)
    {
        ++m_unanswered;
        request_tab_close(view, [self = NonnullRefPtr { *this }, tab = view.make_weak_ptr()](bool closes) {
            if (closes)
                self->m_closing_tabs.append(tab);
            else
                self->m_declined = true;
            self->did_answer();
        });
    }

    void did_answer()
    {
        if (--m_unanswered != 0)
            return;
        m_call->release_removal_slot();
        // A close check reports approval before closing the tab. Wait for the approved
        // tabs to leave the model and for their onRemoved events before replying.
        if (!m_closing_tabs.is_empty()) {
            placement_waiters().append({
                .views = move(m_closing_tabs),
                .page = m_call->page,
                .callback = [self = NonnullRefPtr { *this }] { self->finish(); },
                .tab_change = PlacementWaiter::TabChange::Removal,
            });
            settle_awaited_tabs();
            return;
        }
        finish();
    }

private:
    void finish()
    {
        if (!m_sender_tab) {
            respond(true);
            return;
        }
        auto sender_tab = move(m_sender_tab);
        request_tab_close(*sender_tab, [self = NonnullRefPtr { *this }](bool closes) {
            self->respond(closes);
        });
    }

    void respond(bool sender_tab_closes)
    {
        Optional<String> error;
        if (m_declined || !sender_tab_closes)
            error = "A tab was not closed"_string;
        m_call->respond(move(error));
    }

    NonnullRefPtr<PendingCall> m_call;
    // NB: One more than the tabs whose checks run, until each was started, so that a check that answers at once does
    //     not finish the call early.
    size_t m_unanswered { 1 };
    bool m_declined { false };
    Vector<WeakPtr<ViewImplementation>> m_closing_tabs;
    WeakPtr<ViewImplementation> m_sender_tab;
};

// The first window report need not include a tab that webNavigation has already
// named. Allow a call to wait once for startup and then once for its tabs.
enum class RequestStage : u8 {
    Initial,
    AfterStartup,
    AfterPlacement,
};

static void handle_request(WebContentPage& page, Extension const& extension, CanonicalNavigable const& sender, URL::URL const& sender_url, Web::HTML::CrossProcessId document_id, ExtensionAPIReply reply, StringView function_name, StringView arguments_json, RequestStage stage)
{
    auto call = adopt_ref(*new PendingCall(page, extension, document_id, move(reply)));
    auto reject = [&](String error) {
        call->reply(move(error), {});
    };
    auto resolve = [&](Optional<String> json) {
        call->reply({}, move(json));
    };

    auto is_of_windows = function_name.starts_with("windows."sv);
    auto unqualified_name = is_of_windows ? function_name.substring_view("windows."sv.length()) : function_name;
    if (unqualified_name.is_one_of("addListener"sv, "removeListener"sv)) {
        if (auto result = listen(document_id, is_of_windows ? "windows"sv : "tabs"sv, unqualified_name == "addListener"sv, arguments_json); result.is_error())
            reject(result.release_error());
        else
            resolve({});
        return;
    }

    // NB: A document in a tab acts from that tab, a popup from the window of its tab, and a background page from no tab.
    auto sender_view = sender.top_level_traversable().view();
    Optional<u64> sender_tab_id;
    Optional<u64> sender_window_id;
    if (sender_view.has_value() && is_tab_of(extension, *sender_view))
        sender_tab_id = sender_view->view_id();
    else if (sender_view.has_value() && (sender_view->is_extension_popup() || sender_view->extension_sidebar_window().has_value()))
        sender_window_id = window_id_of(*sender_view);
    else if (sender_view.has_value() && sender_view->is_extension_background_page() && Application::web_content_options().is_test_mode == IsTestMode::Yes)
        sender_window_id = last_focused_window_for_testing(*sender_view);

    auto retry = [&](String error, RequestStage next_stage) {
        return [call, sender = sender.make_weak_ptr(), sender_url, function_name = MUST(String::from_utf8(function_name)), arguments_json = MUST(String::from_utf8(arguments_json)), error = move(error), next_stage] {
            if (!call->page->is_open())
                return;
            if (!sender || !call->extension->is_loaded()) {
                call->respond(error);
                return;
            }
            handle_request(call->page, call->extension, *sender, sender_url, call->document_id, move(call->reply), function_name, arguments_json, next_stage);
        };
    };

    // Background scripts can act on the current window or its active tab while the UI is still opening its startup
    // tabs. Wait for the first complete snapshot. Only the listeners above, tabs.getCurrent() (a background page
    // never has a tab) and search.get() are independent of the tabs and windows the UI reports.
    if (stage == RequestStage::Initial && sender_view.has_value() && sender_view->is_extension_background_page()
        && !function_name.is_one_of("getCurrent"sv, "search.get"sv) && ui_is_starting_for(extension.uuid())) {
        if (!can_wait_for_placement(page)) {
            reject("Too many calls waiting for the first browser windows"_string);
            return;
        }
        placement_waiters().append({ {}, page, retry("The extension page is gone"_string, RequestStage::AfterStartup), extension.uuid() });
        return;
    }

    auto action = extension.handle_tabs_request(function_name, arguments_json, placed_tabs(), window_model(), sender_tab_id, sender_window_id);
    send_changed_successors();
    // NB: A tab that a page opened is named in other events, as of webNavigation, before the UI reports its window, so a
    //     call that names such a tab runs again once it is placed or gone. That is soon, as a tab that the UI does not
    //     report gets a window of its own. A call that also names an ID of no such tab fails at once.
    if (stage != RequestStage::AfterPlacement && action.kind == ExtensionTabsAction::Kind::Error) {
        // Keep the API's error for a single ID. In a list, the first unknown ID can be waiting
        // for placement, so name the ID that actually failed.
        for (auto tab_id : action.tab_ids) {
            auto view = ViewImplementation::find_view_by_id(tab_id);
            if (!view.has_value() || !is_tab_of(extension, *view)) {
                reject(action.tab_ids.size() == 1 ? move(action.string) : MUST(String::formatted("Invalid tab ID: {}", tab_id)));
                return;
            }
        }
        if (when_placed(page, action.tab_ids, retry(action.string, RequestStage::AfterPlacement)))
            return;
    }
    // NB: The tab of an action is one of the tabs that the request was given.
    auto view_of_tab = [&](u64 tab_id) {
        auto view = ViewImplementation::find_view_by_id(tab_id);
        VERIFY(view.has_value());
        return &view.value();
    };
    auto prepare_for_navigation = [&](ViewImplementation& view) {
        if (view.ensure_page_for_discarded_tab())
            return true;
        reject("Could not restore the discarded tab"_string);
        return false;
    };
    switch (action.kind) {
    case ExtensionTabsAction::Kind::Result:
        resolve(move(action.string));
        return;
    case ExtensionTabsAction::Kind::Error:
        reject(move(action.string));
        return;
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/create
    case ExtensionTabsAction::Kind::Create: {
        // NB: A tab opens as a window of its own only where no UI places tabs in windows. A UI would put it in the window
        //     of its opener, which it did not report.
        if (action.opens_window && has_ui()) {
            reject("The browser cannot open such a window"_string);
            return;
        }
        // NB: A copy of a tab opens in the window of that tab, and a tab for a window opens as private as that window.
        auto opener = action.tab_id != 0 ? Optional<ViewImplementation&> { *view_of_tab(action.tab_id) } : sender_view;
        if (auto window_id = action.window_key != 0 ? FFI::web_extensions_window_model_window_with_key(&window_model(), action.window_key) : 0; window_id != 0) {
            if (auto in_window = active_tab_of(window_id); in_window.has_value())
                opener = in_window;
        }
        auto view = opener.has_value() ? opener->open_blank_new_tab_for_extension(action.active == true ? Web::HTML::ActivateTab::Yes : Web::HTML::ActivateTab::No, opener->is_private()) : Optional<ViewImplementation&> {};
        if (!view.has_value()) {
            reject("The tab could not be opened"_string);
            return;
        }
        if (action.allow_scripts_to_close)
            view->allow_scripts_to_close();
        if (action.opener_tab_id.has_value())
            FFI::web_extensions_window_model_set_opener(&window_model(), view->view_id(), *action.opener_tab_id);
        bool restored_history = false;
        if (function_name == "duplicate"sv) {
            view->copy_tab_state_from(action.tab_id, false);
            auto& source = *view_of_tab(action.tab_id);
            if (!source.deferred_first_load().has_value())
                restored_history = view->copy_session_history_from(source);
        } else if (action.muted == true) {
            view->set_page_mute_state(Web::HTML::MuteState::Muted, extension.id());
        }
        if (action.discarded_title.has_value()) {
            view->defer_first_load(*action.url, *action.discarded_title);
        } else if (!restored_history) {
            view->load_from_browser_ui(action.url.value_or(Application::settings().new_tab_page_url()));
        }
        when_ready(*view, action.active == true, [call, view_id = view->view_id(), opens_window = action.opens_window, window_key = action.window_key, pinned = action.pinned.value_or(false), moves = move(action.moves)](Optional<ViewImplementation const&> view) {
            if (!view.has_value()) {
                call->answer_that_tab_is_gone(view_id);
                return;
            }
            auto placement = placement_of(*view);
            if (opens_window && placement.has_value())
                call->answer_with_window(placement->window_id, true);
            else if (window_key != 0)
                place_created_tab(call, view_id, window_key, pinned, moves.is_empty() ? Optional<u32> {} : moves.first().index);
            else
                call->answer_with_tab(*view);
        });
        return;
    }
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/search/query
    case ExtensionTabsAction::Kind::Search: {
        auto const& settings = Application::settings();
        auto engine = action.search_engine.has_value() ? settings.find_search_engine_by_name(*action.search_engine) : settings.search_engine_settings().engine;
        if (!engine.has_value()) {
            reject(action.search_engine.has_value() ? MUST(String::formatted("{} was not found", *action.search_engine)) : "There is no search engine"_string);
            return;
        }
        auto url = URL::Parser::basic_parse(engine->format_search_query_for_navigation(action.string.bytes_as_string_view().trim_whitespace()));
        if (!url.has_value()) {
            reject("The search could not be made"_string);
            return;
        }
        // NB: The new window opens as windows.create() opens one.
        if (action.window_key != 0) {
            WindowRequest request;
            request.kind = WindowRequest::Kind::OpenWindow;
            request.focused = true;
            request.urls.append(url.release_value());
            send_window_request(action.window_key, move(request), [call](Optional<String> error, Optional<u64> new_window_key) {
                if (!error.has_value() && !new_window_key.has_value())
                    error = "The window could not be opened"_string;
                call->respond(move(error));
            });
            return;
        }
        if (action.opens_window && has_ui()) {
            reject("The browser cannot open such a window"_string);
            return;
        }
        auto view = action.tab_id != 0 ? Optional<ViewImplementation&> { *view_of_tab(action.tab_id) }
            : sender_view.has_value()  ? sender_view->open_blank_new_tab_for_extension(Web::HTML::ActivateTab::Yes, sender_view->is_private())
                                       : Optional<ViewImplementation&> {};
        if (!view.has_value()) {
            reject("The tab could not be opened"_string);
            return;
        }
        view->load_for_extension(*url);
        resolve({});
        return;
    }
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/search/get
    // NB: The query URLs of the engines are not given out, as in other browsers.
    case ExtensionTabsAction::Kind::ListSearchEngines: {
        auto const& settings = Application::settings();
        auto default_engine = settings.search_engine_settings().engine;
        JsonArray engines;
        for (auto const& engine : settings.search_engines()) {
            JsonObject object;
            object.set("name"sv, engine.name);
            object.set("isDefault"sv, default_engine.has_value() && default_engine->name == engine.name);
            engines.must_append(move(object));
        }
        resolve(engines.serialized());
        return;
    }
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/update
    case ExtensionTabsAction::Kind::Update: {
        auto* view = view_of_tab(action.tab_id);
        if (action.url.has_value()) {
            if (!prepare_for_navigation(*view))
                return;
            view->load_for_extension(*action.url, action.load_replace ? Web::Bindings::NavigationHistoryBehavior::Replace : Web::Bindings::NavigationHistoryBehavior::Auto);
        } else if (action.active == true && !has_ui()) {
            view->load_if_deferred();
        }
        if (action.opener_tab_id.has_value() && FFI::web_extensions_window_model_set_opener(&window_model(), view->view_id(), *action.opener_tab_id))
            fire_tab_updated(*view, { .opener = true });
        if (action.auto_discardable.has_value())
            view->set_auto_discardable(*action.auto_discardable);
        if (action.muted.has_value())
            view->set_page_mute_state(*action.muted ? Web::HTML::MuteState::Muted : Web::HTML::MuteState::Unmuted, extension.id());
        // NB: The UI pins the tab after it showed it, if the call asks for both, as its messages arrive in order.
        if (action.pinned.has_value()) {
            if (action.active == true && !placement_of(*view)->active && view->on_activate_tab)
                view->on_activate_tab();
            WindowRequest request;
            request.kind = WindowRequest::Kind::SetTabPinned;
            request.view_id = action.tab_id;
            request.pinned = *action.pinned;
            send_window_request(action.window_key, move(request), [call, tab_id = action.tab_id](Optional<String> error, Optional<u64>) {
                auto view = ViewImplementation::find_view_by_id(tab_id);
                if (!error.has_value() && view.has_value()) {
                    call->answer_with_tab(*view);
                    return;
                }
                call->respond(error.value_or(MUST(String::formatted("Invalid tab ID: {}", tab_id))));
            });
            return;
        }
        if (action.active != true) {
            call->answer_with_tab(*view);
            return;
        }
        // NB: The tab is one of those that the request was given, so extensions know where it is.
        if (!placement_of(*view)->active && view->on_activate_tab)
            view->on_activate_tab();
        when_ready(*view, true, [call, tab_id = action.tab_id](Optional<ViewImplementation const&> view) {
            if (view.has_value())
                call->answer_with_tab(*view);
            else
                call->answer_that_tab_is_gone(tab_id);
        });
        return;
    }
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/discard
    case ExtensionTabsAction::Kind::Discard: {
        // The call finishes after every tab has saved its page state and either unloaded or declined.
        struct Batch : RefCounted<Batch> {
            size_t pending;
            NonnullRefPtr<PendingCall> call;
            WeakPtr<ViewImplementation> single_tab;
            Batch(size_t count, NonnullRefPtr<PendingCall> call)
                : pending(count)
                , call(move(call))
            {
            }
            void complete()
            {
                if (--pending != 0)
                    return;
                if (single_tab && single_tab->has_discarded_document())
                    return call->respond({}, tab_json(call->extension, *single_tab));
                call->respond({});
            }
        };
        auto batch = make_ref_counted<Batch>(action.tab_ids.size() + 1, call);
        if (action.tab_ids.size() == 1)
            batch->single_tab = view_of_tab(action.tab_ids.first())->make_weak_ptr();
        for (auto tab_id : action.tab_ids)
            view_of_tab(tab_id)->discard_for_extension([batch] { batch->complete(); });
        batch->complete();
        return;
    }
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/remove
    case ExtensionTabsAction::Kind::Remove: {
        // NB: Each tab closes as soon as its pages approve, so that a page that does not answer keeps only its own tab
        //     open. A tab that goes away before its pages answer counts as closed.
        WeakPtr<ViewImplementation> sender_tab;
        Vector<ViewImplementation*> tabs;
        for (auto tab_id : action.tab_ids) {
            auto* view = view_of_tab(tab_id);
            if (tab_id == sender_tab_id)
                sender_tab = view->make_weak_ptr();
            else
                tabs.append(view);
        }
        if (!tabs.is_empty() && !call->reserve_removal_slot())
            return;
        auto removal = adopt_ref(*new TabRemoval(call, move(sender_tab)));
        for (auto* view : tabs)
            removal->check(*view);
        removal->did_answer();
        return;
    }
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/move
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/highlight
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/windows/create
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/windows/update
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/windows/remove
    // NB: What the call resolves with is what the Hub knows once the UI answered, after the reports of the change.
    case ExtensionTabsAction::Kind::MoveTabs:
    case ExtensionTabsAction::Kind::ActivateTab:
    case ExtensionTabsAction::Kind::OpenWindow:
    case ExtensionTabsAction::Kind::ChangeWindow:
    case ExtensionTabsAction::Kind::RemoveWindow: {
        WindowRequest request;
        request.focused = action.focused;
        request.state = action.window_state;
        request.is_popup = action.is_popup;
        request.is_private = action.is_private;
        request.left = action.left;
        request.top = action.top;
        request.width = action.width;
        request.height = action.height;
        request.draw_attention = action.draw_attention;
        request.title_preface = move(action.title_preface);
        auto window_key = action.window_key;
        switch (action.kind) {
        case ExtensionTabsAction::Kind::MoveTabs:
            request.kind = WindowRequest::Kind::MoveTabs;
            window_key = action.moves.first().to_key;
            // NB: Whoever does the requests for the windows that the tabs move between does all of the moves.
            for (auto const& step : action.moves) {
                if (test_window_owners().get(step.from_key) != test_window_owners().get(window_key) || test_window_owners().get(step.to_key) != test_window_owners().get(window_key)) {
                    reject("The tabs cannot move between these windows"_string);
                    return;
                }
                request.moves.append({ step.tab_id, step.to_key, step.index });
            }
            break;
        case ExtensionTabsAction::Kind::ActivateTab:
            request.kind = WindowRequest::Kind::ActivateTab;
            request.view_id = action.tab_id;
            break;
        case ExtensionTabsAction::Kind::OpenWindow:
            request.kind = WindowRequest::Kind::OpenWindow;
            if (action.tab_id != 0)
                request.view_id = action.tab_id;
            request.urls = move(action.urls);
            request.allow_scripts_to_close = action.allow_scripts_to_close;
            request.extension_name = extension.name();
            break;
        case ExtensionTabsAction::Kind::ChangeWindow:
            request.kind = WindowRequest::Kind::ChangeWindow;
            request.window_key = window_key;
            break;
        default:
            if (!call->reserve_removal_slot())
                return;
            request.kind = WindowRequest::Kind::RemoveWindow;
            request.window_key = window_key;
            break;
        }
        send_window_request(window_key, move(request), [call, action = move(action)](Optional<String> error, Optional<u64> new_window_key) {
            if (error.has_value()) {
                call->respond(move(error));
                return;
            }
            switch (action.kind) {
            case ExtensionTabsAction::Kind::MoveTabs: {
                JsonArray moved;
                for (auto const& step : action.moves) {
                    auto view = ViewImplementation::find_view_by_id(step.tab_id);
                    if (!view.has_value())
                        continue;
                    if (auto json = tab_json(call->extension, *view); json.has_value())
                        moved.must_append(MUST(JsonValue::from_string(*json)));
                }
                call->respond({}, moved.serialized());
                return;
            }
            case ExtensionTabsAction::Kind::ActivateTab:
            case ExtensionTabsAction::Kind::ChangeWindow:
                call->answer_with_window(action.window_id, action.populate);
                return;
            case ExtensionTabsAction::Kind::RemoveWindow:
                call->release_removal_slot();
                // The UI can have approved the close while the Hub still has tabs in this window.
                // The model stops taking reports of a closing window until it drops the window.
                if (!FFI::web_extensions_window_model_takes_reports_of(&window_model(), action.window_key)) {
                    placement_waiters().append({ {}, call->page, [call] { call->respond({}); }, {}, action.window_key });
                    return;
                }
                call->respond({});
                return;
            case ExtensionTabsAction::Kind::OpenWindow: {
                auto window_id = new_window_key.has_value() ? FFI::web_extensions_window_model_window_with_key(&window_model(), *new_window_key) : 0;
                if (window_id == 0) {
                    call->respond("The window could not be opened"_string);
                    return;
                }
                call->answer_with_window(window_id, true);
                return;
            }
            default:
                call->respond({});
                return;
            }
        });
        return;
    }
    case ExtensionTabsAction::Kind::Capture: {
        // A rectangle uses document coordinates and can include content outside the viewport.
        auto visible_only = function_name == "captureVisibleTab"sv && !action.capture_rect.has_value();
        capture_tab(call, *view_of_tab(action.tab_id), visible_only, action);
        return;
    }
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/detectLanguage
    case ExtensionTabsAction::Kind::DetectLanguage:
        // Like Firefox, allow this for any tab the extension can see, even if it can't read the URL.
        // The language may come from the page's lang attribute. Only return a short primary subtag.
        view_of_tab(action.tab_id)->page_translation().request_language([call](Optional<String> language) {
            auto subtag = language.has_value() ? primary_language_subtag(*language) : StringView {};
            if (subtag.length() > 3 || !Unicode::is_unicode_language_subtag(subtag))
                subtag = "und"sv;
            call->respond({}, JsonValue(MUST(String::from_utf8(subtag)).to_ascii_lowercase()).serialized());
        });
        return;
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/reload
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/goBack
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/goForward
    // NB: A tab with nowhere to go stays where it is.
    case ExtensionTabsAction::Kind::Reload:
    case ExtensionTabsAction::Kind::GoBack:
    case ExtensionTabsAction::Kind::GoForward: {
        auto* view = view_of_tab(action.tab_id);
        if (!prepare_for_navigation(*view))
            return;
        if (action.kind == ExtensionTabsAction::Kind::Reload)
            view->reload(action.bypass_cache ? BypassCache::Yes : BypassCache::No);
        else if (view->deferred_first_load().has_value())
            view->load_if_deferred();
        else
            view->traverse_the_history_by_delta(action.kind == ExtensionTabsAction::Kind::GoBack ? -1 : 1);
        resolve({});
        return;
    }
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/setZoomSettings
    case ExtensionTabsAction::Kind::SetZoomScope:
        view_of_tab(action.tab_id)->set_zoom_is_per_tab(action.zoom_is_per_tab);
        resolve({});
        return;
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/setZoom
    case ExtensionTabsAction::Kind::SetZoom: {
        auto* view = view_of_tab(action.tab_id);
        // A zoom factor of 0 resets to the user's default in either scope.
        if (action.zoom != 0 && (action.zoom < ZOOM_MIN_LEVEL || action.zoom > ZOOM_MAX_LEVEL)) {
            reject(MUST(String::formatted("Zoom value {} out of range (must be between {} and {})", action.zoom, ZOOM_MIN_LEVEL, ZOOM_MAX_LEVEL)));
            return;
        }
        view->set_zoom_and_update_settings(action.zoom == 0 ? Application::settings().zoom_for_host({}, IsPrivate::No) : action.zoom);
        resolve({});
        return;
    }
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/sendMessage
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/connect
    case ExtensionTabsAction::Kind::DeliverMessage:
    case ExtensionTabsAction::Kind::Connect: {
        auto* view = view_of_tab(action.tab_id);
        if (!view->has_traversable()) {
            reject(MUST(String::from_utf8(Extension::no_message_receiver_error)));
            return;
        }
        JsonObject message_sender;
        message_sender.set("id"sv, extension.id());
        message_sender.set("url"sv, sender_url.serialize());
        message_sender.set("origin"sv, extension.base_url().origin().serialize());
        message_sender.set("documentId"sv, Web::WebExtensions::document_id_for_api(document_id));
        if (action.kind == ExtensionTabsAction::Kind::Connect)
            ExtensionPorts::connect_to_tab(extension, { page, document_id, {} }, message_sender.serialized(), call->reply, view->traversable(), action);
        else
            page.send_extension_message_to_tab(extension, document_id, message_sender.serialized(), move(call->reply), view->traversable(), action);
        return;
    }
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/executeScript
    case ExtensionTabsAction::Kind::ExecuteScript:
    case ExtensionTabsAction::Kind::InsertCSS:
    case ExtensionTabsAction::Kind::RemoveCSS: {
        auto* view = view_of_tab(action.tab_id);
        if (!view->has_traversable()) {
            reject("The tab has no document"_string);
            return;
        }
        ExtensionContentScripts::inject(extension, move(call->reply), view->traversable(), action);
        return;
    }
    }
    VERIFY_NOT_REACHED();
}

void handle_request(WebContentPage& page, Extension const& extension, CanonicalNavigable const& sender, URL::URL const& sender_url, Web::HTML::CrossProcessId document_id, ExtensionAPIReply reply, StringView function_name, StringView arguments_json)
{
    handle_request(page, extension, sender, sender_url, document_id, move(reply), function_name, arguments_json, RequestStage::Initial);
}

}
