/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/LexicalPath.h>
#include <LibCore/EventLoop.h>
#include <LibGfx/SystemTheme.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/WebView/Utilities.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionSidebar.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/WebContentPage.h>

namespace WebView {

u64 ExtensionSidebar::window_id()
{
    return *view().extension_sidebar_window();
}

void ExtensionSidebar::attach()
{
    auto& page = view();
    auto close = [weak = page.make_weak_ptr()] {
        Core::deferred_invoke([weak] {
            if (weak)
                Application::the().close_extension_sidebar_view(weak->view_id());
        });
    };
    page.on_new_web_view = [&page](auto, auto, CanonicalTraversable& traversable) {
        auto tab = ExtensionTabs::active_tab_of(*page.extension_sidebar_window());
        if (!tab.has_value() || !tab->on_new_web_view)
            return String {};
        return tab->on_new_web_view(Web::HTML::ActivateTab::Yes, {}, traversable);
    };
    page.on_fullscreen_window = [&page] { page.deny_fullscreen_window(); };
    page.add_navigation_listener({
        .on_load_start = {},
        .on_load_finish = [this](URL::URL const& url) {
            if (url == m_url)
                m_loaded = true;
        },
    });
    page.on_close = [close] { close(); };
    page.on_web_content_crashed = [close](auto) { close(); };
}

void ExtensionSidebar::set_visible(bool visible)
{
    if (m_visible == visible)
        return;
    m_visible = visible;
    set_view_visible(visible);
}

void ExtensionSidebar::set_view_visible(bool visible)
{
    view().set_system_visibility_state(visible ? Web::HTML::VisibilityState::Visible : Web::HTML::VisibilityState::Hidden);
}

void ExtensionSidebar::show(URL::URL url)
{
    if (m_url == url && (m_loaded || view().is_loading()))
        return;
    m_loaded = false;
    m_url = move(url);
    view().load_from_browser_ui(m_url);
}

class HeadlessSidebarView final : public HeadlessWebView {
public:
    AK_ALLOC_WITH_KMALLOC;

    HeadlessSidebarView(Core::AnonymousBuffer theme, u64 window_id)
        : HeadlessWebView(move(theme), { 320, 600 })
    {
        m_extension_sidebar_window = window_id;
    }

    ErrorOr<void> initialize()
    {
        TRY(initialize_tab(Web::HTML::VisibilityState::Visible));
        on_request_alert = [this](auto const&, auto const&) { alert_closed(); };
        on_request_confirm = [this](auto const&, auto const&) { confirm_closed(false); };
        on_request_prompt = [this](auto const&, auto const&, auto const&) { prompt_closed({}); };
        on_request_before_unload = [](auto const&, auto on_complete) { on_complete(true); };
        return {};
    }
};

class HeadlessSidebar final : public ExtensionSidebar {
public:
    AK_ALLOC_WITH_KMALLOC;

    HeadlessSidebar(String id, NonnullOwnPtr<HeadlessSidebarView> view)
        : ExtensionSidebar(move(id))
        , m_view(move(view))
    {
    }

    virtual ViewImplementation& view() override { return *m_view; }

private:
    NonnullOwnPtr<HeadlessSidebarView> m_view;
};

OwnPtr<ExtensionSidebar> Application::create_extension_sidebar(ViewImplementation&, u64 window_id, String extension_id)
{
    auto path = LexicalPath::join(s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = Gfx::load_system_theme(path.string());
    if (theme.is_error())
        return {};
    auto view = make<HeadlessSidebarView>(theme.release_value(), window_id);
    if (view->initialize().is_error())
        return {};
    return make<HeadlessSidebar>(move(extension_id), move(view));
}

static void send_panel_event(Extension const& extension, String const& name, u64 window_id, ExtensionSidebar const& sidebar)
{
    if (!extension.has_side_panel_permission())
        return;
    JsonObject info;
    info.set("windowId"sv, window_id);
    if (sidebar.tab_id.has_value())
        info.set("tabId"sv, *sidebar.tab_id);
    info.set("path"sv, MUST(String::from_utf8(sidebar.url().serialize_path())));
    JsonArray arguments;
    arguments.must_append(move(info));
    auto json = arguments.serialized();
    WebContentPage::for_each_extension_document(extension, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) {
        page.async_deliver_extension_event(document_id, {}, 0, name, json);
    });
}

ErrorOr<void, String> Application::open_extension_sidebar(u64 window_id, Extension const& extension)
{
    auto tab = ExtensionTabs::active_tab_of(window_id);
    if (!tab.has_value())
        return MUST(String::formatted("No window with id: {}.", window_id));
    return open_extension_sidebar(window_id, extension, tab->view_id());
}

ErrorOr<void, String> Application::open_extension_sidebar(u64 window_id, Extension const& extension, Optional<u64> tab_id)
{
    auto state = extension.sidebar_state(tab_id, window_id);
    if (!state.has_value() && tab_id.has_value())
        return MUST(String::formatted("No active side panel for tabId: {}", *tab_id));
    if (!state.has_value())
        return MUST(String::formatted("No active side panel for windowId: {}", window_id));
    auto url = URL::Parser::basic_parse(state->path, extension.base_url());
    if (!url.has_value() || !url->origin().is_same_origin(extension.base_url().origin()))
        return "The sidebar must show a page of the extension"_string;

    auto owner = tab_id.has_value() && extension.has_side_panel(tab_id) ? tab_id : Optional<u64> {};
    auto tab = ExtensionTabs::active_tab_of(window_id);
    // NB: The sidebar opens only in a window that the extension runs in.
    if (!tab.has_value() || !ExtensionTabs::is_tab_of(extension, *tab))
        return MUST(String::formatted("No window with id: {}.", window_id));
    auto* panel = extension_sidebar_for_scope(window_id, owner);
    auto opening = !panel || panel->extension_id() != extension.id();
    if (opening && !extension.has_sidebar() && !extension.has_side_panel_registration(window_id, owner))
        return {};
    if (owner.has_value() && *owner != tab->view_id()) {
        if (opening) {
            if (panel)
                close_extension_sidebar_view(panel->view().view_id());
            m_extension_sidebars_to_open_on_activation.set(*owner, extension.id());
        }
        return {};
    }
    if (opening) {
        auto sidebar = create_extension_sidebar(*tab, window_id, extension.id());
        if (!sidebar)
            return "Unable to open the sidebar"_string;
        sidebar->attach();
        sidebar->tab_id = owner;
        panel = sidebar.ptr();
        m_extension_sidebars.set(panel->view().view_id(), sidebar.release_nonnull());
    }
    for (auto view_id : m_extension_sidebars.keys()) {
        auto* other = m_extension_sidebars.get(view_id).value();
        if (other == panel || other->window_id() != window_id)
            continue;
        if (other->tab_id == owner)
            close_extension_sidebar_view(view_id);
        else
            other->set_visible(false);
    }
    panel->follows_active_tab = tab_id.has_value();
    panel->set_visible(true);
    panel->show(url.release_value());
    if (opening && !ui_places_tabs_in_windows())
        extension_sidebar_opened(panel->view().view_id());
    return {};
}

void Application::extension_sidebar_opened(u64 view_id)
{
    auto panel = m_extension_sidebars.get(view_id);
    if (!panel.has_value() || (*panel)->presented)
        return;
    auto& sidebar = **panel;
    sidebar.presented = true;
    if (auto extension = extension_registry().find_by_id(sidebar.extension_id()))
        send_panel_event(*extension, "sidePanel.onOpened"_string, sidebar.window_id(), sidebar);
}

ExtensionSidebar* Application::visible_extension_sidebar(u64 window_id) const
{
    for (auto const& entry : m_extension_sidebars) {
        if (entry.value->visible() && entry.value->window_id() == window_id)
            return entry.value.ptr();
    }
    return nullptr;
}

ExtensionSidebar* Application::extension_sidebar_for_scope(u64 window_id, Optional<u64> tab_id) const
{
    for (auto const& entry : m_extension_sidebars) {
        if (entry.value->tab_id == tab_id && entry.value->window_id() == window_id)
            return entry.value.ptr();
    }
    return nullptr;
}

void Application::refresh_extension_sidebar(u64 window_id, bool tab_changed)
{
    auto tab = ExtensionTabs::active_tab_of(window_id);
    if (!tab.has_value())
        return;
    auto* visible = visible_extension_sidebar(window_id);
    if (visible && visible->tab_id.has_value() && *visible->tab_id != tab->view_id())
        visible->set_visible(false);
    if (tab_changed) {
        if (auto id = m_extension_sidebars_to_open_on_activation.take(tab->view_id()); id.has_value()) {
            auto extension = extension_registry().find_by_id(*id);
            if (extension && !open_extension_sidebar(window_id, *extension, tab->view_id()).is_error())
                return;
        }
    }
    auto* sidebar = tab_changed ? extension_sidebar_for_scope(window_id, tab->view_id()) : nullptr;
    if (tab_changed && !sidebar)
        sidebar = extension_sidebar_for_scope(window_id, {});
    if (!sidebar)
        sidebar = visible;
    if (!sidebar)
        return;
    auto extension = extension_registry().find_by_id(sidebar->extension_id());
    if (extension) {
        if (sidebar->tab_id.has_value() && *sidebar->tab_id != tab->view_id() && (!extension->has_sidebar() || !extension->has_side_panel({})))
            return;
        Optional<u64> target;
        if (!extension->has_sidebar())
            target = sidebar->tab_id;
        else if ((tab_changed || sidebar->follows_active_tab) && extension->sidebar_state(tab->view_id()).has_value())
            target = tab->view_id();
        auto result = open_extension_sidebar(window_id, *extension, target);
        if (!result.is_error())
            return;
    }
    close_extension_sidebar_view(sidebar->view().view_id());
}

void Application::refresh_extension_sidebars(StringView extension_id)
{
    auto extension = extension_registry().find_by_id(extension_id);
    if (!extension)
        return;
    m_extension_sidebars_to_open_on_activation.remove_all_matching([&](u64 tab_id, auto const& id) {
        return id == extension_id && !extension->has_side_panel(tab_id);
    });
    HashTable<u64> windows;
    for (auto view_id : m_extension_sidebars.keys()) {
        auto* sidebar = m_extension_sidebars.get(view_id).value();
        if (sidebar->extension_id() != extension_id)
            continue;
        if (sidebar->tab_id.has_value() && !extension->has_side_panel(sidebar->tab_id)) {
            close_extension_sidebar_view(view_id);
            continue;
        }
        if (sidebar->visible())
            windows.set(sidebar->window_id());
        else if (!sidebar->tab_id.has_value() && !extension->has_side_panel({}))
            close_extension_sidebar_view(view_id);
    }
    for (auto window_id : windows)
        refresh_extension_sidebar(window_id);
}

ErrorOr<void, String> Application::close_extension_side_panel(u64 window_id, Extension const& extension, Optional<u64> tab_id)
{
    if (!extension.has_side_panel(tab_id)) {
        if (tab_id.has_value())
            return MUST(String::formatted("No active tab-specific side panel for tabId: {}", *tab_id));
        return MUST(String::formatted("No active side panel for windowId: {}", window_id));
    }
    if (tab_id.has_value() && m_extension_sidebars_to_open_on_activation.get(*tab_id) == extension.id())
        m_extension_sidebars_to_open_on_activation.remove(*tab_id);
    auto* panel = extension_sidebar_for_scope(window_id, tab_id);
    if (panel && panel->extension_id() == extension.id())
        close_extension_sidebar_view(panel->view().view_id());
    return {};
}

void Application::close_extension_sidebar_for_tab(u64 window_id, u64 tab_id)
{
    m_extension_sidebars_to_open_on_activation.remove(tab_id);
    if (auto* sidebar = extension_sidebar_for_scope(window_id, tab_id))
        close_extension_sidebar_view(sidebar->view().view_id());
}

bool Application::close_extension_sidebar(u64 window_id, StringView extension_id)
{
    auto* sidebar = visible_extension_sidebar(window_id);
    if (!sidebar || sidebar->extension_id() != extension_id)
        return false;
    close_extension_sidebar_view(sidebar->view().view_id());
    return true;
}

void Application::close_extension_sidebars_in_window(u64 window_id)
{
    for (auto view_id : m_extension_sidebars.keys()) {
        if (m_extension_sidebars.get(view_id).value()->window_id() == window_id)
            close_extension_sidebar_view(view_id);
    }
}

bool Application::close_extension_sidebar_view(u64 view_id)
{
    auto removed = m_extension_sidebars.take(view_id);
    if (!removed.has_value())
        return false;
    auto& sidebar = **removed;
    if (sidebar.view().has_traversable()) {
        sidebar.view().traversable().for_each_hosting_page([](WebContentPage& page) {
            page.async_set_extension_view(Web::WebExtensions::ExtensionViewType::None, {}, {});
        });
    }
    if (sidebar.presented) {
        if (auto extension = extension_registry().find_by_id(sidebar.extension_id()))
            send_panel_event(*extension, "sidePanel.onClosed"_string, sidebar.window_id(), sidebar);
    }
    return true;
}

void Application::close_all_extension_sidebars()
{
    m_extension_sidebars_to_open_on_activation.clear();
    auto sidebars = move(m_extension_sidebars);
}

bool Application::can_toggle_extension_sidebar(Extension const& extension, Optional<u64> tab_id) const
{
    if (extension.has_sidebar())
        return true;
    if (!tab_id.has_value())
        return false;
    auto tab = ViewImplementation::find_view_by_id(*tab_id);
    if (!tab.has_value())
        return false;
    auto window = ExtensionTabs::window_id_of(*tab);
    if (!window.has_value())
        return false;
    if (auto* visible = visible_extension_sidebar(*window); visible && visible->extension_id() == extension.id())
        return true;
    auto owner = extension.has_side_panel(tab_id) ? tab_id : Optional<u64> {};
    auto* panel = extension_sidebar_for_scope(*window, owner);
    return (panel && panel->extension_id() == extension.id()) || extension.has_side_panel_registration(*window, owner);
}

bool Application::extension_sidebar_is_open(u64 window_id, StringView extension_id) const
{
    auto* sidebar = visible_extension_sidebar(window_id);
    return sidebar && sidebar->presented && sidebar->extension_id() == extension_id;
}

bool Application::extension_sidebar_may_show(u64 view_id, URL::URL const& url) const
{
    auto sidebar = m_extension_sidebars.get(view_id);
    return sidebar.has_value() && (*sidebar)->url().origin().is_same_origin(url.origin());
}

}
