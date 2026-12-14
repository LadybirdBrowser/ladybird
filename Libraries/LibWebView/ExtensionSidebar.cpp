/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/LexicalPath.h>
#include <LibCore/EventLoop.h>
#include <LibGfx/SystemTheme.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/WebView/Utilities.h>
#include <LibWebView/Application.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionSidebar.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/HeadlessWebView.h>

namespace WebView {

void ExtensionSidebar::attach()
{
    auto& page = view();
    auto close = [weak = page.make_weak_ptr()] {
        Core::deferred_invoke([weak] {
            if (weak)
                Application::the().close_extension_sidebar(*weak->extension_sidebar_window());
        });
    };
    page.on_new_web_view = [&page](auto, auto, CanonicalTraversable& traversable) {
        auto tab = ExtensionTabs::active_tab_of(*page.extension_sidebar_window());
        if (!tab.has_value() || !tab->on_new_web_view)
            return String {};
        return tab->on_new_web_view(Web::HTML::ActivateTab::Yes, {}, traversable);
    };
    page.on_close = [close] { close(); };
    page.on_web_content_crashed = [close](auto) { close(); };
    page.on_request_alert = [&page](auto const&) { page.alert_closed(); };
    page.on_request_confirm = [&page](auto const&) { page.confirm_closed(false); };
    page.on_request_prompt = [&page](auto const&, auto const&) { page.prompt_closed({}); };
    page.on_request_before_unload = [](auto const&, auto on_complete) { on_complete(true); };
}

void ExtensionSidebar::show(URL::URL url, String title)
{
    if (title != m_title) {
        m_title = move(title);
        set_title(m_title);
    }
    if (m_url == url)
        return;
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

    ErrorOr<void> initialize() { return initialize_tab(Web::HTML::VisibilityState::Visible); }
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

ErrorOr<void, String> Application::open_extension_sidebar(u64 window_id, Extension const& extension)
{
    auto tab = ExtensionTabs::active_tab_of(window_id);
    if (!tab.has_value())
        return MUST(String::formatted("No window with id: {}.", window_id));
    auto state = extension.sidebar_state(tab->view_id());
    if (!state.has_value())
        return MUST(String::formatted("No active side panel for windowId: {}", window_id));
    auto url = URL::Parser::basic_parse(state->path, extension.base_url());
    if (!url.has_value() || !url->origin().is_same_origin(extension.base_url().origin()))
        return "The sidebar must show a page of the extension"_string;

    if (!extension_sidebar_is_open(window_id, extension.id())) {
        auto sidebar = create_extension_sidebar(*tab, window_id, extension.id());
        if (!sidebar)
            return "Unable to open the sidebar"_string;
        close_extension_sidebar(window_id);
        sidebar->attach();
        m_extension_sidebars.set(window_id, sidebar.release_nonnull());
    }
    m_extension_sidebars.get(window_id).value()->show(url.release_value(), move(state->action.title));
    return {};
}

void Application::refresh_extension_sidebar(u64 window_id)
{
    auto sidebar = m_extension_sidebars.get(window_id);
    if (!sidebar.has_value())
        return;
    auto extension = extension_registry().find_by_id((*sidebar)->extension_id());
    if (!extension || open_extension_sidebar(window_id, *extension).is_error())
        close_extension_sidebar(window_id);
}

void Application::refresh_extension_sidebars(StringView extension_id)
{
    for (auto window_id : m_extension_sidebars.keys()) {
        if (extension_sidebar_is_open(window_id, extension_id))
            refresh_extension_sidebar(window_id);
    }
}

void Application::close_extension_sidebar(u64 window_id)
{
    auto sidebar = m_extension_sidebars.take(window_id);
}

void Application::close_all_extension_sidebars()
{
    auto sidebars = move(m_extension_sidebars);
}

bool Application::extension_sidebar_is_open(u64 window_id, StringView extension_id) const
{
    auto sidebar = m_extension_sidebars.get(window_id);
    return sidebar.has_value() && (*sidebar)->extension_id() == extension_id;
}

bool Application::extension_sidebar_may_show(u64 window_id, URL::URL const& url) const
{
    auto sidebar = m_extension_sidebars.get(window_id);
    return sidebar.has_value() && (*sidebar)->url().origin().is_same_origin(url.origin());
}

}
