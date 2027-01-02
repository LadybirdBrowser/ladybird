/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/Vector.h>
#include <LibWebCommon/HTML/ActivateTab.h>
#include <LibWebView/Autocomplete.h>
#include <LibWebView/BookmarkStore.h>
#include <LibWebView/Settings.h>

#include <QKeySequence>
#include <QObject>
#include <QPointer>

class QAction;
class QMenu;
class QWidget;

namespace Ladybird {

class WebContentView;

// Bookmarks live in the UI. The Hub gets the tree and its edits for extensions.
class Bookmarks final
    : public WebView::BookmarkStoreObserver
    , public WebView::SettingsObserver {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit Bookmarks(WebView::BookmarkStore&);
    virtual ~Bookmarks() override;

    void add_bookmark(WebView::BookmarkItem::Bookmark, Optional<String const&> target_folder_id = {});
    void edit_bookmark(String const& id, WebView::BookmarkItem::Bookmark, WebView::BookmarkStore::FolderChange);
    Vector<WebView::AutocompleteSuggestion> suggestions_for(StringView query, size_t max_suggestions) const;

    static QList<QKeySequence> shortcuts();
    QMenu& create_menu(QWidget& parent);
    QAction& create_bookmark_action(QWidget& parent, WebView::BookmarkItem const&, Optional<String const&> parent_folder_id = {});
    QMenu& create_folder_menu(QWidget& parent, WebView::BookmarkItem const&, Optional<String const&> parent_folder_id = {});

    enum class ContextMenuType {
        Bar,
        Bookmark,
        Folder,
    };
    QMenu& create_context_menu(QWidget& parent, ContextMenuType, String const& id = {}, Optional<String> target_folder_id = {}, Optional<String> parent_folder_id = {});
    // Moving and deleting the items is up to whoever shows them, which asks the user about it first.
    QMenu& create_context_menu_for_items(QWidget& parent, ReadonlySpan<String> ids, Function<void()> on_move, Function<void()> on_delete);

    QList<QAction*> actions_with_shortcuts() const { return { m_manage_bookmarks_action, m_toggle_bookmark_action, m_bookmark_all_tabs_action, m_toggle_bookmark_bar_action }; }
    QAction* toggle_bookmark_bar_action() { return m_toggle_bookmark_bar_action; }
    void update_toggle_bookmark_action();
    void open_in_new_tab(String const& bookmark_id, Web::HTML::ActivateTab, WebContentView* source_view = nullptr);

private:
    virtual void bookmarks_changed() override;
    virtual void bookmark_changed(WebView::BookmarkChange const&) override;

    virtual void appearance_changed() override;
    virtual void tab_settings_changed() override;

    void create_actions();
    void add_show_bookmarks_bar_menu(QMenu&);
    void rebuild_menu_items(QMenu&);
    void update_show_bookmarks_bar_actions();

    void open_url(URL::URL const&) const;
    void open_url_in_new_tab(URL::URL const&, Web::HTML::ActivateTab) const;
    void open_url_in_new_window(String const& bookmark_id, WebView::IsPrivate) const;
    Vector<URL::URL> urls_to_open(ReadonlySpan<String> ids) const;
    void open_folder_in_new_tabs(String const& folder_id) const;
    void open_urls_in_new_tabs(ReadonlySpan<URL::URL>) const;

    void update_autocomplete_bookmarks();

    WebView::BookmarkStore& m_store;

    QObject m_action_owner;
    QAction* m_manage_bookmarks_action { nullptr };
    QAction* m_toggle_bookmark_action { nullptr };
    QAction* m_bookmark_all_tabs_action { nullptr };
    QAction* m_bookmarks_separator { nullptr };
    QAction* m_toggle_bookmark_bar_action { nullptr };
    QAction* m_show_bookmarks_bar_always_action { nullptr };
    QAction* m_show_bookmarks_bar_never_action { nullptr };
    QAction* m_show_bookmarks_bar_on_hover_action { nullptr };
    QAction* m_show_bookmarks_bar_on_new_tab_page_action { nullptr };
    Vector<QPointer<QMenu>> m_menus;
    Vector<QPointer<QMenu>> m_show_bookmarks_bar_menus;

    Vector<WebView::AutocompleteBookmark> m_autocomplete_bookmarks;
};

}
