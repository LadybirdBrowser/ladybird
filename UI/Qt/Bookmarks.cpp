/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonObject.h>
#include <LibURL/InternalURLs.h>
#include <LibURL/URL.h>
#include <LibWebView/AutocompleteRanker.h>
#include <LibWebView/FaviconStore.h>
#include <LibWebView/HistoryStore.h>
#include <LibWebView/URL.h>
#include <UI/Qt/Application.h>
#include <UI/Qt/Bookmarks.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/ContextMenus.h>
#include <UI/Qt/HubConnection.h>
#include <UI/Qt/Icon.h>
#include <UI/Qt/Menu.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/Tab.h>

#include <QActionGroup>
#include <QMenu>

namespace Ladybird {

Bookmarks::Bookmarks(WebView::BookmarkStore& store)
    : WebView::BookmarkStoreObserver(store)
    , WebView::SettingsObserver(Application::settings())
    , m_store(store)
{
    update_autocomplete_bookmarks();
    create_actions();

    HashTable<String> favicon_hashes;
    for (auto const& favicon_hash : m_store.favicon_hashes())
        favicon_hashes.set(favicon_hash);
    Application::the().remove_unreferenced_favicons(move(favicon_hashes));
}

Bookmarks::~Bookmarks() = default;

void Bookmarks::bookmarks_changed()
{
    update_autocomplete_bookmarks();

    for (auto const& menu : m_menus) {
        if (menu)
            rebuild_menu_items(*menu);
    }

    Application::the().rebuild_bookmarks_menu();
    update_toggle_bookmark_action();
}

void Bookmarks::bookmark_changed(WebView::BookmarkChange const& change)
{
    // A background script can already be editing bookmarks before the first toolbar update reaches us.
    auto* hub = HubConnection::the_if_connected();
    if (!hub)
        return;

    // Send only the item that changed, without favicons or children.
    auto const& item = change.item;
    auto const& title = item.is_bookmark() ? item.bookmark().title : item.folder().title;
    JsonObject object;
    object.set("id"sv, item.id);
    using Kind = WebView::BookmarkChange::Kind;
    if (change.kind != Kind::Changed) {
        if (change.position.parent_id.has_value())
            object.set("parentId"sv, *change.position.parent_id);
        object.set("index"sv, change.position.index);
    }
    switch (change.kind) {
    case Kind::Created:
        object.set("dateAdded"sv, item.date_added.milliseconds_since_epoch());
        object.set("lastModified"sv, item.last_modified.milliseconds_since_epoch());
        [[fallthrough]];
    case Kind::Removed:
        object.set("kind"sv, change.kind == Kind::Created ? "created"sv : "removed"sv);
        object.set("title"sv, title.value_or(String {}));
        if (item.is_bookmark())
            object.set("url"sv, item.bookmark().url.serialize());
        break;
    case Kind::Changed:
        object.set("kind"sv, "changed"sv);
        if (change.title_changed)
            object.set("title"sv, title.value_or(String {}));
        if (change.url_changed)
            object.set("url"sv, item.bookmark().url.serialize());
        break;
    case Kind::Moved:
        object.set("kind"sv, "moved"sv);
        if (change.old_position.parent_id.has_value())
            object.set("oldParentId"sv, *change.old_position.parent_id);
        object.set("oldIndex"sv, change.old_position.index);
        break;
    }
    hub->async_bookmark_changed(object.serialized());

    // Import creates a folder and its descendants. Removing a folder reports only the folder.
    if (change.kind == Kind::Created && item.is_folder()) {
        auto const& children = item.folder().children;
        for (size_t i = 0; i < children.size(); ++i)
            bookmark_changed({ Kind::Created, children[i], { item.id, i } });
    }
}

void Bookmarks::appearance_changed()
{
    update_show_bookmarks_bar_actions();
}

void Bookmarks::tab_settings_changed()
{
    update_show_bookmarks_bar_actions();
}

#if defined(AK_OS_MACOS)
static constexpr auto manage_bookmarks_shortcut = Qt::CTRL | Qt::ALT | Qt::Key_B;
#else
static constexpr auto manage_bookmarks_shortcut = Qt::CTRL | Qt::SHIFT | Qt::Key_O;
#endif
static constexpr auto toggle_bookmark_shortcut = Qt::CTRL | Qt::Key_D;
static constexpr auto bookmark_all_tabs_shortcut = Qt::CTRL | Qt::SHIFT | Qt::Key_D;
static constexpr auto toggle_bookmark_bar_shortcut = Qt::CTRL | Qt::SHIFT | Qt::Key_B;

QList<QKeySequence> Bookmarks::shortcuts()
{
    return { manage_bookmarks_shortcut, toggle_bookmark_shortcut, bookmark_all_tabs_shortcut, toggle_bookmark_bar_shortcut };
}

void Bookmarks::create_actions()
{
    m_manage_bookmarks_action = create_action(m_action_owner, "Manage Bookmarks"sv, []() {
        Application::the().activate_or_open_tab_with_url(URL::about_bookmarks());
    });
    m_manage_bookmarks_action->setShortcut(manage_bookmarks_shortcut);

    auto* show_bookmarks_bar_group = new QActionGroup(&m_action_owner);

    auto add_show_bookmarks_bar_option = [&](StringView name, WebView::ShowBookmarksBar value) {
        auto* action = create_action(m_action_owner, name, [value]() {
            auto appearance = Application::settings().appearance();
            appearance.show_bookmarks_bar = value;
            Application::settings().set_appearance(appearance);
        });
        action->setCheckable(true);

        show_bookmarks_bar_group->addAction(action);
        return action;
    };

    m_show_bookmarks_bar_always_action = add_show_bookmarks_bar_option("Always"sv, WebView::ShowBookmarksBar::Always);
    m_show_bookmarks_bar_never_action = add_show_bookmarks_bar_option("Never"sv, WebView::ShowBookmarksBar::Never);
    m_show_bookmarks_bar_on_hover_action = add_show_bookmarks_bar_option("Only When Hovering the Navigation Toolbar"sv, WebView::ShowBookmarksBar::OnHover);
    m_show_bookmarks_bar_on_new_tab_page_action = add_show_bookmarks_bar_option("Only on the New Tab Page"sv, WebView::ShowBookmarksBar::OnNewTabPage);

    m_toggle_bookmark_action = create_action(m_action_owner, "Toggle Bookmark"sv, []() {
        Application::the().show_bookmark_popover();
    });
    m_toggle_bookmark_action->setShortcut(toggle_bookmark_shortcut);
    update_toggle_bookmark_action();

    m_bookmark_all_tabs_action = create_action(m_action_owner, "Bookmark All Tabs…"sv, [this]() {
        auto bookmarks = Application::the().bookmarks_for_all_tabs_in_active_window();
        if (bookmarks.is_empty())
            return;

        auto default_title = MUST(UnixDateTime::now().to_string("Saved Tabs %Y-%m-%d"sv));
        Application::the().display_add_bookmark_folder_dialog(default_title)->when_resolved([this, bookmarks = move(bookmarks)](Application::BookmarkDialogResult result) mutable {
            auto& folder = result.data.get<WebView::BookmarkItem::Folder>();
            auto folder_id = m_store.add_folder(move(folder.title), result.target_folder_id);

            for (auto& bookmark : bookmarks)
                add_bookmark(move(bookmark), folder_id);
        });
    });
    m_bookmark_all_tabs_action->setShortcut(bookmark_all_tabs_shortcut);

    m_toggle_bookmark_bar_action = create_action(m_action_owner, "Show Bookmarks Bar"sv, [this]() {
        if (Application::settings().appearance().show_bookmarks_bar == WebView::ShowBookmarksBar::Always)
            m_show_bookmarks_bar_never_action->trigger();
        else
            m_show_bookmarks_bar_always_action->trigger();
    });
    m_toggle_bookmark_bar_action->setShortcut(toggle_bookmark_bar_shortcut);

    m_bookmarks_separator = new QAction(&m_action_owner);
    m_bookmarks_separator->setSeparator(true);

    update_show_bookmarks_bar_actions();
}

void Bookmarks::add_show_bookmarks_bar_menu(QMenu& parent)
{
    auto* menu = parent.addMenu("Show Bookmarks Bar");
    menu->addAction(m_show_bookmarks_bar_always_action);
    menu->addAction(m_show_bookmarks_bar_never_action);
    menu->addAction(m_show_bookmarks_bar_on_hover_action);
    menu->addAction(m_show_bookmarks_bar_on_new_tab_page_action);

    auto const& tab_settings = Application::settings().tab_settings();
    menu->menuAction()->setVisible(!tab_settings.vertical_tabs_enabled || !tab_settings.everything_in_sidebar);

    m_show_bookmarks_bar_menus.remove_all_matching([](auto const& menu) { return !menu; });
    m_show_bookmarks_bar_menus.append(menu);
}

QMenu& Bookmarks::create_menu(QWidget& parent)
{
    auto* menu = ChromeStyle::create_width_limited_menu("&Bookmarks", parent);
    menu->addAction(m_manage_bookmarks_action);
    add_show_bookmarks_bar_menu(*menu);
    menu->addSeparator();
    menu->addAction(m_toggle_bookmark_action);
    menu->addAction(m_bookmark_all_tabs_action);
    dismiss_menu_on_tab_selection_change(*menu);
    menu->addAction(m_bookmarks_separator);
    rebuild_menu_items(*menu);

    m_menus.remove_all_matching([](auto const& menu) { return !menu; });
    m_menus.append(menu);

    return *menu;
}

static void load_cached_favicon(WebView::BookmarkItem::Bookmark& bookmark)
{
    if (bookmark.favicon_hash.has_value() && !bookmark.favicon_is_site_fallback)
        return;

    auto& history = Application::history_store();
    auto& favicon_store = Application::favicon_store(WebView::IsPrivate::No);

    auto find_page_favicon = [&history](URL::URL const& url) -> Optional<ByteBuffer> {
        if (auto entry = history.entry_for_url(url); entry.has_value() && !entry->favicon_root_site.has_value())
            return move(entry->favicon_png);
        return {};
    };

    auto page_url = WebView::favicon_page_url(bookmark.url);
    auto page_favicon = find_page_favicon(bookmark.url);
    if (!page_favicon.has_value() && bookmark.url.includes_credentials())
        page_favicon = find_page_favicon(page_url);
    if (page_favicon.has_value()) {
        if (auto hash = favicon_store.add_favicon(page_favicon.release_value()); hash.has_value()) {
            bookmark.favicon_hash = move(hash);
            bookmark.favicon_is_site_fallback = false;
            return;
        }
    }

    if (bookmark.favicon_hash.has_value())
        return;

    if (auto favicon = history.root_favicon_for_url(bookmark.url); favicon.has_value()) {
        bookmark.favicon_hash = favicon_store.add_favicon(favicon.release_value());
        bookmark.favicon_is_site_fallback = bookmark.favicon_hash.has_value();
        return;
    }

    // A loaded page can have an icon even when history is disabled.
    auto const* tab = Application::the().active_tab();
    if (!tab || !tab->is_loaded())
        return;

    auto const& view = tab->view();
    if (view.is_private() == WebView::IsPrivate::No && WebView::favicon_page_url(view.url()).equals(page_url, URL::ExcludeFragment::Yes)) {
        bookmark.favicon_hash = view.favicon_hash();
        bookmark.favicon_is_site_fallback = view.favicon_is_root();
    }
}

void Bookmarks::add_bookmark(WebView::BookmarkItem::Bookmark bookmark, Optional<String const&> target_folder_id)
{
    load_cached_favicon(bookmark);
    m_store.add_bookmark(move(bookmark.url), move(bookmark.title), move(bookmark.favicon_hash), target_folder_id, bookmark.favicon_is_site_fallback);
}

QMenu& Bookmarks::create_context_menu(QWidget& parent, ContextMenuType type, String const& id, Optional<String> target_folder_id, Optional<String> parent_folder_id)
{
    auto* menu = new QMenu(&parent);

    auto add_bookmark = [this, target_folder_id]() {
        Application::the().display_add_bookmark_dialog(target_folder_id)->when_resolved([this](Application::BookmarkDialogResult result) {
            this->add_bookmark(move(result.data.get<WebView::BookmarkItem::Bookmark>()), result.target_folder_id);
        });
    };

    auto add_folder = [this, target_folder_id]() {
        Application::the().display_add_bookmark_folder_dialog({}, target_folder_id)->when_resolved([this](Application::BookmarkDialogResult result) {
            auto& folder = result.data.get<WebView::BookmarkItem::Folder>();
            m_store.add_folder(move(folder.title), result.target_folder_id);
        });
    };

    switch (type) {
    case ContextMenuType::Bar:
        menu->setTitle("Bookmarks Bar Context Menu");
        add_menu_action(*menu, "Add Bookmark…"sv, move(add_bookmark));
        add_menu_action(*menu, "New Folder…"sv, move(add_folder));
        break;

    case ContextMenuType::Bookmark: {
        menu->setTitle("Bookmark Context Menu");

        add_menu_action(*menu, "Open in New Tab"sv, [this, id]() { open_in_new_tab(id, Web::HTML::ActivateTab::Yes); });
        if (auto* tab = Application::the().active_tab(); !tab || tab->view().is_private() == WebView::IsPrivate::No) {
            add_menu_action(*menu, "Open in New Window"sv, [this, id]() { open_url_in_new_window(id, WebView::IsPrivate::No); });
        }
        add_menu_action(*menu, "Open in Private Window"sv, [this, id]() { open_url_in_new_window(id, WebView::IsPrivate::Yes); });
        menu->addSeparator();
        add_menu_action(*menu, "Edit…"sv, [this, id, parent_folder_id]() {
            auto current_bookmark = m_store.find_item_by_id(id);
            if (!current_bookmark.has_value() || !current_bookmark->is_bookmark())
                return;

            Application::the().display_edit_bookmark_dialog(*current_bookmark, parent_folder_id)->when_resolved([this, id, parent_folder_id](Application::BookmarkDialogResult result) {
                auto saved_item = m_store.find_item_by_id(id);
                if (!saved_item.has_value() || !saved_item->is_bookmark())
                    return;

                auto& bookmark = result.data.get<WebView::BookmarkItem::Bookmark>();

                if (!saved_item->bookmark().url.equals(bookmark.url, URL::ExcludeFragment::Yes))
                    load_cached_favicon(bookmark);

                m_store.edit_bookmark(id, move(bookmark.url), move(bookmark.title), move(bookmark.favicon_hash), bookmark.favicon_is_site_fallback);
                if (parent_folder_id != result.target_folder_id)
                    m_store.move_item(id, result.target_folder_id, NumericLimits<size_t>::max());
            });
        });
        add_menu_action(*menu, "Copy Link"sv, [this, id]() {
            auto bookmark = m_store.find_item_by_id(id);
            if (!bookmark.has_value() || !bookmark->is_bookmark())
                return;
            Application::the().set_clipboard_text(MUST(String::from_byte_string(WebView::url_text_to_copy(bookmark->bookmark().url))));
        });
        add_menu_action(*menu, "Delete"sv, [this, id]() { m_store.remove_item(id); });
        menu->addSeparator();
        add_menu_action(*menu, "New Folder…"sv, move(add_folder));
        break;
    }

    case ContextMenuType::Folder:
        menu->setTitle("Bookmark Folder Context Menu");
        add_menu_action(*menu, "Open All in Tabs"sv, [this, id]() { open_folder_in_new_tabs(id); });
        menu->addSeparator();
        add_menu_action(*menu, "Edit Folder…"sv, [this, id, parent_folder_id]() {
            auto current_folder = m_store.find_item_by_id(id);
            if (!current_folder.has_value() || !current_folder->is_folder())
                return;
            Application::the().display_edit_bookmark_folder_dialog(*current_folder, parent_folder_id)->when_resolved([this, id, parent_folder_id](Application::BookmarkDialogResult result) {
                auto& folder = result.data.get<WebView::BookmarkItem::Folder>();
                m_store.edit_folder(id, move(folder.title));
                if (parent_folder_id != result.target_folder_id)
                    m_store.move_item(id, result.target_folder_id, NumericLimits<size_t>::max());
            });
        });
        add_menu_action(*menu, "Delete Folder"sv, [this, id]() { m_store.remove_item(id); });
        menu->addSeparator();
        add_menu_action(*menu, "Add Bookmark…"sv, move(add_bookmark));
        add_menu_action(*menu, "New Folder…"sv, move(add_folder));
        break;
    }

    menu->addSeparator();
    add_show_bookmarks_bar_menu(*menu);
    if (type != ContextMenuType::Bar) {
        if (auto* tab = Application::the().active_tab(); tab && tab->is_loaded()) {
            auto& view = tab->view();
            auto request_id = allocate_browser_menu_request_id();
            auto response = HubConnection::the().send_sync_but_allow_failure<Messages::HubServer::ViewBookmarkMenuItems>(view.view_id(), request_id, id);
            add_extension_menus(*menu, view, ExtensionMenuLocation::Bookmark, response ? response->take_menus() : Vector<WebView::ExtensionMenu> {}, request_id);
        }
    }
    return *menu;
}

QMenu& Bookmarks::create_context_menu_for_items(QWidget& parent, ReadonlySpan<String> ids, Function<void()> on_move, Function<void()> on_delete)
{
    auto* menu = new QMenu(&parent);
    menu->setTitle("Bookmark Selection Context Menu");

    if (auto urls = urls_to_open(ids); !urls.is_empty()) {
        add_menu_action(*menu, MUST(String::formatted("Open All in Tabs ({})", urls.size())), [this, ids = Vector<String> { ids }]() { open_urls_in_new_tabs(urls_to_open(ids)); });
        menu->addSeparator();
    }

    add_menu_action(*menu, "Move to Folder…"sv, move(on_move));
    add_menu_action(*menu, "Delete"sv, move(on_delete));
    return *menu;
}

static String bookmark_menu_title(String const& title)
{
    // Qt treats text after a tab in a menu label as a keyboard shortcut.
    return MUST(title.replace("\t"sv, " "sv, ReplaceMode::All));
}

QAction& Bookmarks::create_bookmark_action(QWidget& parent, WebView::BookmarkItem const& item, Optional<String const&> parent_folder_id)
{
    auto const& bookmark = item.bookmark();

    auto* action = create_action(parent, bookmark_menu_title(bookmark.title.value_or({})), [this, url = bookmark.url] {
        open_url(url);
        if (auto* tab = Application::the().active_tab())
            tab->view().setFocus();
    });

    auto favicon = bookmark.favicon_hash.has_value() ? m_store.favicon_png(*bookmark.favicon_hash) : OptionalNone {};
    action->setIcon(favicon.has_value() ? favicon_from_png(favicon->bytes(), 16) : create_chrome_icon(ChromeIcon::Globe, parent.palette()));
    action->setToolTip(qstring_from_ak_string(bookmark.url.serialize()));
    action->setProperty("id", qstring_from_ak_string(item.id));
    action->setProperty("type", QStringLiteral("bookmark"));

    if (parent_folder_id.has_value()) {
        auto folder_id = qstring_from_ak_string(*parent_folder_id);
        action->setProperty("target_folder_id", folder_id);
        action->setProperty("parent_folder_id", folder_id);
    }

    return *action;
}

QMenu& Bookmarks::create_folder_menu(QWidget& parent, WebView::BookmarkItem const& item, Optional<String const&> parent_folder_id)
{
    auto const& folder = item.folder();

    auto title = bookmark_menu_title(folder.title.value_or("(no title)"_string));
    auto* menu = ChromeStyle::create_width_limited_menu(qstring_from_ak_string(title), parent);
    size_t bookmark_count = 0;

    for (auto const& child : folder.children) {
        if (child.is_bookmark()) {
            menu->addAction(&create_bookmark_action(*menu, child, item.id));
            ++bookmark_count;
        } else {
            menu->addMenu(&create_folder_menu(*menu, child, item.id));
        }
    }

    if (folder.children.is_empty())
        add_menu_action(*menu, "(Empty)"sv)->setEnabled(false);

    if (bookmark_count > 0) {
        menu->addSeparator();
        add_menu_action(*menu, MUST(String::formatted("Open All in Tabs ({})", bookmark_count)), [this, folder_id = item.id] {
            open_folder_in_new_tabs(folder_id);
        });
    }

    auto folder_id = qstring_from_ak_string(item.id);
    menu->setProperty("id", folder_id);
    menu->setProperty("type", QStringLiteral("folder"));
    menu->setProperty("target_folder_id", folder_id);
    if (parent_folder_id.has_value())
        menu->setProperty("parent_folder_id", qstring_from_ak_string(*parent_folder_id));
    menu->setIcon(create_chrome_icon(ChromeIcon::Folder, parent.palette()));

#if defined(AK_OS_MACOS)
    enable_menu_icons(*menu);
#endif

    return *menu;
}

void Bookmarks::rebuild_menu_items(QMenu& menu)
{
    auto actions = menu.actions();

    for (auto index = actions.indexOf(m_bookmarks_separator) + 1; index < actions.size(); ++index) {
        auto* action = actions[index];
        menu.removeAction(action);
        if (auto* submenu = action->menu())
            delete_menu_later(*submenu);
        else
            action->deleteLater();
    }

    for (auto const& item : m_store.root_items()) {
        if (item.is_bookmark())
            menu.addAction(&create_bookmark_action(menu, item));
        else
            menu.addMenu(&create_folder_menu(menu, item));
    }

#if defined(AK_OS_MACOS)
    enable_menu_icons(menu);
#endif
}

void Bookmarks::update_show_bookmarks_bar_actions()
{
    auto const& tab_settings = Application::settings().tab_settings();

    for (auto const& menu : m_show_bookmarks_bar_menus) {
        if (menu)
            menu->menuAction()->setVisible(!tab_settings.vertical_tabs_enabled || !tab_settings.everything_in_sidebar);
    }

    if (Application::settings().appearance().show_bookmarks_bar == WebView::ShowBookmarksBar::Always) {
        m_show_bookmarks_bar_always_action->setShortcuts({});
        set_shortcut_hint(*m_show_bookmarks_bar_never_action, *m_toggle_bookmark_bar_action);
    } else {
        m_show_bookmarks_bar_never_action->setShortcuts({});
        set_shortcut_hint(*m_show_bookmarks_bar_always_action, *m_toggle_bookmark_bar_action);
    }

    switch (Application::settings().appearance().show_bookmarks_bar) {
    case WebView::ShowBookmarksBar::Always:
        m_show_bookmarks_bar_always_action->setChecked(true);
        break;
    case WebView::ShowBookmarksBar::Never:
        m_show_bookmarks_bar_never_action->setChecked(true);
        break;
    case WebView::ShowBookmarksBar::OnHover:
        m_show_bookmarks_bar_on_hover_action->setChecked(true);
        break;
    case WebView::ShowBookmarksBar::OnNewTabPage:
        m_show_bookmarks_bar_on_new_tab_page_action->setChecked(true);
        break;
    }
}

void Bookmarks::update_toggle_bookmark_action()
{
    auto* tab = Application::the().active_tab();
    auto is_bookmarked = tab && m_store.is_bookmarked(tab->view().url());

    m_toggle_bookmark_action->setText(is_bookmarked ? QStringLiteral("Remove Bookmark") : QStringLiteral("Add Bookmark"));
}

void Bookmarks::open_url(URL::URL const& url) const
{
    if (auto* tab = Application::the().active_tab())
        tab->view().load_from_user_input(url);
    else
        open_url_in_new_tab(url, Web::HTML::ActivateTab::Yes);
}

void Bookmarks::open_url_in_new_tab(URL::URL const& url, Web::HTML::ActivateTab activate_tab) const
{
    if (auto* tab = Application::the().active_tab())
        tab->view().open_url_in_new_tab(url, activate_tab);
    else
        Application::the().open_url_in_new_tab(url, activate_tab, {}, WebView::IsPrivate::No);
}

void Bookmarks::open_in_new_tab(String const& bookmark_id, Web::HTML::ActivateTab activate_tab, WebContentView* source_view)
{
    if (auto bookmark = m_store.find_item_by_id(bookmark_id); bookmark.has_value() && bookmark->is_bookmark()) {
        if (source_view)
            source_view->open_url_in_new_tab(bookmark->bookmark().url, activate_tab);
        else
            open_url_in_new_tab(bookmark->bookmark().url, activate_tab);
    }
}

void Bookmarks::open_url_in_new_window(String const& bookmark_id, WebView::IsPrivate is_private) const
{
    auto bookmark = m_store.find_item_by_id(bookmark_id);
    if (!bookmark.has_value() || !bookmark->is_bookmark())
        return;

    if (auto* tab = Application::the().active_tab())
        tab->view().open_url_in_new_window(bookmark->bookmark().url, is_private);
    else
        Application::the().open_url_in_new_window(bookmark->bookmark().url, is_private);
}

// A folder stands for the bookmarks right inside of it, but not for those in its own folders.
Vector<URL::URL> Bookmarks::urls_to_open(ReadonlySpan<String> ids) const
{
    Vector<URL::URL> urls;

    // A bookmark can be given along with the folder that it is in.
    HashTable<WebView::BookmarkItem const*> seen_items;
    auto append_if_bookmark = [&](WebView::BookmarkItem const& item) {
        if (item.is_bookmark() && seen_items.set(&item) == HashSetResult::InsertedNewEntry)
            urls.append(item.bookmark().url);
    };

    for (auto const& id : ids) {
        auto item = m_store.find_item_by_id(id);
        if (!item.has_value())
            continue;

        append_if_bookmark(*item);
        if (item->is_folder()) {
            for (auto const& child : item->folder().children)
                append_if_bookmark(child);
        }
    }

    return urls;
}

void Bookmarks::open_folder_in_new_tabs(String const& folder_id) const
{
    open_urls_in_new_tabs(urls_to_open({ &folder_id, 1 }));
}

void Bookmarks::open_urls_in_new_tabs(ReadonlySpan<URL::URL> urls) const
{
    // NB: URLs that another application handles go through the view, which knows how to ask about that.
    Vector<URL::URL> internal_urls;
    auto* tab = Application::the().active_tab();
    for (auto const& url : urls) {
        if (tab && !WebView::is_url_handled_internally(url))
            tab->view().open_url_in_new_tab(url, Web::HTML::ActivateTab::No);
        else
            internal_urls.append(url);
    }

    Application::the().open_urls_in_new_tabs(internal_urls);
}

static void append_autocomplete_bookmarks(WebView::BookmarkStore const& store, Vector<WebView::AutocompleteBookmark>& autocomplete_bookmarks, ReadonlySpan<WebView::BookmarkItem> items, Optional<String> const& parent_folder)
{
    for (auto const& item : items) {
        if (item.is_bookmark()) {
            auto const& bookmark = item.bookmark();
            autocomplete_bookmarks.append({
                .url = bookmark.url.serialize(URL::ExcludeFragment::Yes),
                .title = bookmark.title,
                .folder = parent_folder,
                .favicon_png = bookmark.favicon_hash.has_value() ? store.favicon_png(*bookmark.favicon_hash) : OptionalNone {},
            });
            continue;
        }

        auto folder = parent_folder;
        if (item.folder().title.has_value() && !item.folder().title->is_empty()) {
            folder = parent_folder.has_value()
                ? MUST(String::formatted("{} / {}", *parent_folder, *item.folder().title))
                : *item.folder().title;
        }

        append_autocomplete_bookmarks(store, autocomplete_bookmarks, item.folder().children, folder);
    }
}

void Bookmarks::update_autocomplete_bookmarks()
{
    m_autocomplete_bookmarks.clear();
    append_autocomplete_bookmarks(m_store, m_autocomplete_bookmarks, m_store.root_items(), {});
}

Vector<WebView::AutocompleteSuggestion> Bookmarks::suggestions_for(StringView query, size_t max_suggestions) const
{
    return WebView::rank_bookmark_suggestions(query.trim_whitespace(), m_autocomplete_bookmarks, WebView::autocomplete_preliminary_limit(max_suggestions));
}

}
