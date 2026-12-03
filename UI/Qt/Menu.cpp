/*
 * Copyright (c) 2025-2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/HistoryStore.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/Icon.h>
#include <UI/Qt/Menu.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/Theme.h>
#include <UI/Qt/WebContentView.h>

#include <QAction>
#include <QActionGroup>
#include <QCryptographicHash>
#include <QHBoxLayout>
#include <QHash>
#include <QLabel>
#include <QMenu>
#include <QPointer>
#include <QPushButton>
#include <QTimer>
#include <QWidget>

namespace Ladybird {

static constexpr auto DYNAMIC_HISTORY_MENU_ITEM_PROPERTY = "LadybirdDynamicHistoryMenuItem";
static constexpr auto HISTORY_NAVIGATION_SEPARATOR_PROPERTY = "LadybirdHistoryNavigationSeparator";
static constexpr size_t RECENT_HISTORY_MENU_ITEM_LIMIT = 15;

QAction* create_action(QObject& parent, StringView text, Function<void()> callback)
{
    auto* action = new QAction(qstring_from_ak_string(text), &parent);
    action->setShortcutVisibleInContextMenu(true);
    if (callback) {
        QObject::connect(action, &QAction::triggered, action, [callback = move(callback)] {
            callback();
        });
    }
    return action;
}

QAction* add_menu_action(QMenu& menu, StringView text, Function<void()> callback)
{
    auto* action = create_action(menu, text, move(callback));
    menu.addAction(action);
    return action;
}

QAction* add_checkable_menu_action(QMenu& menu, StringView text, Function<void(bool)> callback, QActionGroup* group)
{
    auto* action = add_menu_action(menu, text);
    action->setCheckable(true);
    if (group)
        group->addAction(action);
    QObject::connect(action, &QAction::triggered, action, [callback = move(callback)](bool checked) {
        callback(checked);
    });
    return action;
}

void set_shortcut_hint(QAction& action, QAction const& shortcut_owner)
{
    action.setShortcuts(shortcut_owner.shortcuts());
    action.setShortcutContext(Qt::WidgetShortcut);
}

static QAction* create_session_history_traversal_menu_action(QMenu& menu, RemoteView::SessionHistoryTraversalMenuItem const& item)
{
    static constexpr int const MENU_ICON_SIZE = 16;

    auto* action = new QAction(qstring_from_ak_string(item.title), &menu);
    action->setToolTip(qstring_from_ak_string(item.url));
    if (item.favicon_png.has_value())
        action->setIcon(favicon_from_png(item.favicon_png->bytes(), MENU_ICON_SIZE));
    else
        action->setIcon(create_chrome_icon(ChromeIcon::Globe, menu.palette()));
    action->setData(item.step);
    return action;
}

static bool append_session_history_traversal_menu_items(QMenu& menu, WebContentView& view, int direction)
{
    auto items = view.session_history_traversal_menu_items(direction);
    if (items.is_empty())
        return false;

    for (auto const& item : items)
        menu.addAction(create_session_history_traversal_menu_action(menu, item));

#if defined(AK_OS_MACOS)
    enable_menu_icons(menu);
#endif

    return true;
}

void populate_session_history_traversal_menu(QMenu& menu, WebContentView& view, int direction)
{
    menu.clear();
    append_session_history_traversal_menu_items(menu, view, direction);
}

// NB: Qt deletes the native items of a menu's actions when they are removed from it, but not when the menu is
//     destroyed. So the actions are removed from the menu and its submenus first.
static void remove_actions(QMenu& menu)
{
    for (auto* action : menu.actions()) {
        menu.removeAction(action);
        if (auto* submenu = action->menu())
            remove_actions(*submenu);
    }
}

void delete_menu_later(QMenu& menu)
{
    remove_actions(menu);
    menu.deleteLater();
}

QMenu& replace_context_menu(QPointer<QMenu>& shown_menu, QMenu& menu)
{
    // NB: A menu is kept until another is shown in its place, as Cocoa delivers a native menu's choice through queued
    //     events after the menu closes.
    if (shown_menu)
        delete_menu_later(*shown_menu);
    shown_menu = &menu;
    return *shown_menu;
}

void execute_context_menu_later(QPointer<QMenu>& shown_menu, QMenu& menu, QPoint const& global_position)
{
    auto& context_menu = replace_context_menu(shown_menu, menu);

    // NB: Showing a menu runs a nested event loop, which may destroy whatever asked for the menu. So it runs with
    //     nothing of the caller's on the stack.
    QTimer::singleShot(0, &context_menu, [&context_menu, global_position] {
        execute_context_menu(context_menu, global_position);
    });
}

static void insert_dynamic_history_action(QMenu& menu, QAction* before, QAction& action)
{
    action.setProperty(DYNAMIC_HISTORY_MENU_ITEM_PROPERTY, true);
    menu.insertAction(before, &action);
}

static QAction* create_dynamic_history_separator(QMenu& menu)
{
    auto* separator = new QAction(&menu);
    separator->setSeparator(true);
    return separator;
}

// The icon of a favicon in the History menu, decoded and scaled once per distinct PNG.
static QIcon history_menu_favicon(ReadonlyBytes favicon_png, int logical_size)
{
    static constexpr qsizetype MAX_CACHED_FAVICONS = 64;
    static QHash<QByteArray, QIcon> s_favicons;

    auto key = QCryptographicHash::hash(QByteArrayView(favicon_png.data(), static_cast<qsizetype>(favicon_png.size())), QCryptographicHash::Sha1);
    if (auto it = s_favicons.constFind(key); it != s_favicons.constEnd())
        return *it;
    if (s_favicons.size() >= MAX_CACHED_FAVICONS)
        s_favicons.clear();
    auto icon = favicon_from_png(favicon_png, logical_size);
    s_favicons.insert(key, icon);
    return icon;
}

// What the recent entries in a History menu were made from: the view they navigate, and a digest of the menu's palette
// and of each entry's URL, title and favicon. A menu whose entries would come out the same keeps the ones it has.
class HistoryMenuEntriesState final : public QObject {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit HistoryMenuEntriesState(QMenu& menu)
        : QObject(&menu)
    {
        setObjectName(QStringLiteral("LadybirdHistoryMenuEntriesState"));
    }

    QPointer<QObject> context;
    QByteArray digest;
    // The entries' actions navigate through whichever navigator the menu was last updated with.
    HistoryMenuNavigator navigate;
};

// Makes `action` show `entry` and navigate to it, whether the action is new or showed another entry before.
static void show_history_entry_in_action(QAction& action, QMenu& menu, QObject& context, HistoryMenuEntriesState& state, WebView::HistoryEntry const& entry)
{
    static constexpr int const MENU_ICON_SIZE = 16;

    auto title = entry.title.has_value() && !entry.title->is_empty() ? *entry.title : entry.url;
    action.setText(qstring_from_ak_string(title));
    action.setToolTip(qstring_from_ak_string(entry.url));
    if (entry.favicon_png.has_value())
        action.setIcon(history_menu_favicon(entry.favicon_png->bytes(), MENU_ICON_SIZE));
    else
        action.setIcon(create_chrome_icon(ChromeIcon::Globe, menu.palette()));

    QObject::disconnect(&action, &QAction::triggered, nullptr, nullptr);
    auto url = URL::Parser::basic_parse(entry.url);
    action.setEnabled(url.has_value());
    if (url.has_value()) {
        QObject::connect(&action, &QAction::triggered, &context, [&state, url = url.release_value()] {
            // A copy, since navigating can update the menu, and with it the navigator.
            auto navigate = state.navigate;
            if (navigate)
                navigate(url);
        });
    }
}

// NB: Back and Forward stay in the History menu at all times, so their shortcuts work before the menu is first shown.
void add_history_navigation_actions(QMenu& menu, QAction& back, QAction& forward)
{
    auto* first = menu.actions().isEmpty() ? nullptr : menu.actions().first();
    menu.insertAction(first, &back);
    menu.insertAction(first, &forward);
    menu.insertSeparator(first)->setProperty(HISTORY_NAVIGATION_SEPARATOR_PROPERTY, true);
}

static QByteArray digest_of_history_entries(Vector<WebView::HistoryEntry> const& entries, qint64 palette_cache_key)
{
    QCryptographicHash hash(QCryptographicHash::Sha1);
    hash.addData(QByteArrayView(reinterpret_cast<char const*>(&palette_cache_key), sizeof(palette_cache_key)));
    auto add_bytes = [&](ReadonlyBytes bytes) {
        auto size = static_cast<u64>(bytes.size());
        hash.addData(QByteArrayView(reinterpret_cast<char const*>(&size), sizeof(size)));
        hash.addData(QByteArrayView(bytes.data(), static_cast<qsizetype>(bytes.size())));
    };
    for (auto const& entry : entries) {
        add_bytes(entry.url.bytes());
        add_bytes(entry.title.has_value() ? entry.title->bytes() : ReadonlyBytes {});
        // An entry without a favicon shows a fallback icon, and one with an empty favicon shows none.
        u8 const has_favicon = entry.favicon_png.has_value();
        hash.addData(QByteArrayView(reinterpret_cast<char const*>(&has_favicon), sizeof(has_favicon)));
        add_bytes(entry.favicon_png.has_value() ? entry.favicon_png->bytes() : ReadonlyBytes {});
    }
    return hash.result();
}

void update_history_menu(QMenu& menu, WebContentView* view)
{
    if (!view) {
        update_history_menu(menu, nullptr, {}, {});
        return;
    }
    update_history_menu(menu, view, view->recent_history_entries(RECENT_HISTORY_MENU_ITEM_LIMIT), [view = QPointer<WebContentView>(view)](URL::URL const& url) {
        if (view)
            view->load_from_user_input(url);
    });
}

void update_history_menu(QMenu& menu, QObject* context, Vector<WebView::HistoryEntry> const& entries, HistoryMenuNavigator navigate)
{
    // A global menu over D-Bus can ask for the menu to be prepared again and again, and every change to the menu's
    // actions is announced back to it, under item IDs that each new action takes up for good. So the menu is left
    // alone when what it shows wouldn't change, and otherwise keeps its actions and shows other entries in them,
    // adding or removing actions only where the number of entries changes.
    // Only update_history_menu() makes a child of the menu with this name, so the child it finds is its own state.
    auto* state = static_cast<HistoryMenuEntriesState*>(menu.findChild<QObject*>(QStringLiteral("LadybirdHistoryMenuEntriesState"), Qt::FindDirectChildrenOnly));
    if (!state)
        state = new HistoryMenuEntriesState(menu);
    state->navigate = move(navigate);
    // The palette is part of what the menu shows: Entries without a favicon show an icon drawn in its colors.
    auto digest = digest_of_history_entries(entries, menu.palette().cacheKey());
    if (context && state->context == context && !state->digest.isEmpty() && state->digest == digest)
        return;
    state->context = context;
    state->digest = digest;

    Vector<QAction*> entry_actions;
    QAction* separator = nullptr;
    for (auto* action : menu.actions()) {
        if (!action->property(DYNAMIC_HISTORY_MENU_ITEM_PROPERTY).toBool())
            continue;
        if (action->isSeparator())
            separator = action;
        else
            entry_actions.append(action);
    }

    auto shown_entry_count = context ? entries.size() : 0;
    while (entry_actions.size() > shown_entry_count) {
        auto* action = entry_actions.take_last();
        menu.removeAction(action);
        action->deleteLater();
    }
    if (shown_entry_count == 0) {
        if (separator) {
            menu.removeAction(separator);
            separator->deleteLater();
        }
        return;
    }

    // NB: The recent entries go after Back, Forward and the separator below them.
    QAction* insertion_point = nullptr;
    auto actions = menu.actions();
    for (qsizetype i = 0; i < actions.size(); ++i) {
        if (actions[i]->property(HISTORY_NAVIGATION_SEPARATOR_PROPERTY).toBool()) {
            insertion_point = i + 1 < actions.size() ? actions[i + 1] : nullptr;
            break;
        }
    }
    if (!separator) {
        separator = create_dynamic_history_separator(menu);
        insert_dynamic_history_action(menu, insertion_point, *separator);
    }
    while (entry_actions.size() < shown_entry_count) {
        auto* action = new QAction(&menu);
        insert_dynamic_history_action(menu, separator, *action);
        entry_actions.append(action);
    }

    for (size_t i = 0; i < shown_entry_count; ++i)
        show_history_entry_in_action(*entry_actions[i], menu, *context, *state, entries[i]);

#if defined(AK_OS_MACOS)
    enable_menu_icons(menu);
#endif
}

// The menu's zoom row: its label like an item's, and the page's zoom level between buttons to zoom out and in.
MenuZoomRow::MenuZoomRow(QMenu& menu, QAction& zoom_out, QAction& reset_zoom, QAction& zoom_in, QAction& zoom_level)
    : QWidgetAction(&menu)
{
    auto* row = new QWidget(&menu);
    row->setObjectName("LadybirdMenuZoomRow");
    auto* layout = new QHBoxLayout(row);
    layout->setContentsMargins(10, 3, 10, 3);
    layout->setSpacing(2);
    layout->addWidget(new QLabel("Zoom", row), 1);

    auto add_button = [&](char const* object_name, QString const& tooltip, QAction& action) {
        auto* button = new QPushButton(row);
        button->setObjectName(object_name);
        button->setToolTip(tooltip);
        button->setAccessibleName(tooltip);
        button->setFocusPolicy(Qt::NoFocus);
        QObject::connect(button, &QPushButton::clicked, &action, &QAction::trigger);
        layout->addWidget(button);
        return button;
    };
    m_zoom_out = add_button("LadybirdMenuZoomButton", "Zoom Out", zoom_out);
    auto* level = add_button("LadybirdMenuZoomLevel", "Reset Zoom", reset_zoom);
    // NB: The level is drawn in figures of one width, so it doesn't shift as it changes.
    auto level_font = level->font();
    level_font.setFeature(QFont::Tag("tnum"), 1);
    level->setFont(level_font);
    m_zoom_in = add_button("LadybirdMenuZoomButton", "Zoom In", zoom_in);

    auto update_level = [&zoom_level, level] {
        // The address bar hides its zoom action at the default level and keeps its last text.
        level->setText(zoom_level.isVisible() && !zoom_level.text().isEmpty() ? zoom_level.text() : QStringLiteral("100%"));
    };
    QObject::connect(&zoom_level, &QAction::changed, level, update_level);
    update_level();

    setDefaultWidget(row);
    update_style();
}

void MenuZoomRow::update_style()
{
    defaultWidget()->setStyleSheet(ChromeStyle::menu_zoom_row_style_sheet());
    m_zoom_out->setIcon(create_chrome_icon(ChromeIcon::ZoomOut, Theme::panel().body));
    m_zoom_in->setIcon(create_chrome_icon(ChromeIcon::NewTab, Theme::panel().body));
}

ActionBinding::ActionBinding(QWidget& parent)
    : m_action(new QAction(&parent))
{
    update();
    QObject::connect(m_action, &QAction::triggered, m_action, [this] {
        if (m_source)
            m_source->trigger();
    });
}

ActionBinding::~ActionBinding()
{
    delete m_action;
}

void ActionBinding::bind(QAction* source)
{
    if (m_source == source)
        return;
    QObject::disconnect(m_changed_connection);
    QObject::disconnect(m_destroyed_connection);

    m_source = source;
    if (source) {
        m_changed_connection = QObject::connect(source, &QAction::changed, m_action, [this] { update(); });
        m_destroyed_connection = QObject::connect(source, &QObject::destroyed, m_action, [this] { update(); });
    }
    update();
}

void ActionBinding::update()
{
    m_action->setText(m_source ? m_source->text() : QString {});
    m_action->setToolTip(m_source ? m_source->toolTip() : QString {});
    m_action->setEnabled(m_source && m_source->isEnabled());
    m_action->setVisible(!m_source || m_source->isVisible());
}

#if !defined(AK_OS_MACOS)
void execute_context_menu(QMenu& menu, QPoint const& global_position)
{
    menu.exec(global_position);
}
#endif

}
