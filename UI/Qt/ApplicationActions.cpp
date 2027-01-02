/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/TemporaryChange.h>
#include <LibCore/BrowserVersion.h>
#include <LibCore/Environment.h>
#include <LibURL/InternalURLs.h>
#include <LibWebCommon/CSS/PreferredContrast.h>
#include <LibWebCommon/CSS/PreferredMotion.h>
#include <LibWebCommon/Loader/UserAgent.h>
#include <LibWebView/CrashReportOutbox.h>
#include <LibWebView/UserAgent.h>
#include <UI/Qt/Application.h>
#include <UI/Qt/Bookmarks.h>
#include <UI/Qt/ChromeLayout.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/DevToolsPane.h>
#include <UI/Qt/DevToolsWindow.h>
#include <UI/Qt/ExtensionShortcut.h>
#include <UI/Qt/ExtensionWindow.h>
#include <UI/Qt/HubConnection.h>
#include <UI/Qt/LocationEdit.h>
#include <UI/Qt/Menu.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/Tab.h>

#include <QActionGroup>
#include <QApplication>
#include <QClipboard>
#include <QCursor>
#include <QDateTime>
#include <QKeyEvent>
#include <QLineEdit>
#include <QLocale>
#include <QMenu>
#include <QMenuBar>
#include <QPlainTextEdit>
#include <QShortcut>
#include <QThread>
#include <QTimer>
#include <QToolTip>

namespace Ladybird {

static ExtensionWindow* active_extension_window()
{
    return as_if<ExtensionWindow>(QApplication::activeWindow());
}

void Application::run_shortcut_after_page(WebContentView& view, QKeyEvent& event, Optional<Web::HTML::CrossProcessId> document_id)
{
    Optional<ShortcutAfterPage> shortcut;
    if (document_id.has_value())
        shortcut = ShortcutAfterPage { QThread::currentThread()->loopLevel(), &view, *document_id };
    TemporaryChange change { m_shortcut_after_page, move(shortcut) };
    QApplication::sendEvent(view.parentWidget(), &event);
}

Optional<Application::ShortcutAfterPage const&> Application::shortcut_after_page() const
{
    // NB: The shortcut can open a dialog that runs an event loop of its own, whose shortcuts are the dialog's.
    if (!m_shortcut_after_page.has_value() || m_shortcut_after_page->event_loop_level != QThread::currentThread()->loopLevel())
        return {};
    return *m_shortcut_after_page;
}

// The page of the developer tools that the user types in, docked or not.
static WebContentView* focused_devtools_view()
{
    Tab* tab = nullptr;
    if (auto* window = DevToolsWindow::active())
        tab = &window->tab();
    else
        tab = Application::the().active_tab();
    auto* pane = tab ? tab->devtools_pane() : nullptr;
    return pane && pane->view() && pane->view()->hasFocus() ? pane->view() : nullptr;
}

Tab* Application::active_tab() const
{
    if (auto* window = DevToolsWindow::active())
        return &window->tab();
    return m_active_window ? m_active_window->current_tab() : nullptr;
}

void Application::leave_devtools_window() const
{
    if (auto* window = DevToolsWindow::active())
        window->tab().activate_with_window();
}

bool Application::actions_follow_view(RemoteView const& view) const
{
    return active_view() == &view || focused_devtools_view() == &view;
}

WebContentView* Application::active_view() const
{
    if (auto* window = active_extension_window())
        return &window->view();
    if (auto* tab = active_tab(); tab && tab->is_loaded())
        return &tab->view();
    return nullptr;
}

template<typename Callback>
static Function<void()> on_active_view(Callback callback)
{
    return [callback = move(callback)]() {
        if (auto* view = Application::the().active_view())
            callback(*view);
    };
}

// A shortcut that the page left to the browser runs only while the page shows the document that got the key. Keys pressed
// in a side panel or a popup of an extension work on the tab here, as the menus do.
template<typename Callback>
static Function<void()> on_active_view_for_document(WebView::DocumentCommand command, Callback callback)
{
    return on_active_view([command, callback = move(callback)](auto& view) {
        if (auto shortcut = Application::the().shortcut_after_page(); shortcut.has_value() && shortcut->view == &view) {
            view.run_command_for_document(shortcut->document_id, command);
            return;
        }
        callback(view);
    });
}

// The developer tools zoom while the user is in them.
template<typename Callback>
static Function<void()> zoom_active_view(WebView::DocumentCommand command, Callback callback)
{
    return [callback, zoom_page = on_active_view_for_document(command, callback)]() {
        if (auto* view = focused_devtools_view())
            callback(*view);
        else
            zoom_page();
    };
}

static Function<void()> reload_active_view(WebView::BypassCache bypass_cache)
{
    auto command = bypass_cache == WebView::BypassCache::Yes ? WebView::DocumentCommand::ReloadBypassingCache : WebView::DocumentCommand::Reload;
    return on_active_view_for_document(command, [bypass_cache](auto& view) {
        view.reload(bypass_cache);
        view.setFocus();
    });
}

// Menu bar actions don't reach a focused text field in the browser chrome on their own. Run them on that field instead
// of on the page behind it.
template<typename TextFieldCallback, typename ViewCallback>
static Function<void()> on_focused_text_field_or_active_view(WebView::DocumentCommand command, TextFieldCallback text_field_callback, ViewCallback view_callback)
{
    return [command, text_field_callback = move(text_field_callback), view_callback = move(view_callback)]() {
        auto* view = focused_devtools_view();
        if (!view)
            view = Application::the().active_view();
        if (view && view->page_cover_color().has_value())
            view = nullptr;
        // NB: A side panel or a popup of an extension gets the editing commands of its own keys.
        if (auto shortcut = Application::the().shortcut_after_page(); shortcut.has_value()) {
            if (!shortcut->view->page_cover_color().has_value())
                shortcut->view->run_command_for_document(shortcut->document_id, command);
            return;
        }
        auto* focus_widget = QApplication::focusWidget();
        if (auto* line_edit = qobject_cast<QLineEdit*>(focus_widget)) {
            text_field_callback(*line_edit);
            return;
        }
        if (auto* text_edit = qobject_cast<QPlainTextEdit*>(focus_widget)) {
            text_field_callback(*text_edit);
            return;
        }
        if (view)
            view_callback(*view);
    };
}

QMenuBar* Application::create_application_menu_bar(ForBrowserWindow for_browser_window)
{
    auto* menu_bar = new QMenuBar();

    auto* file_menu = menu_bar->addMenu("&File");
    file_menu->addAction(m_new_tab_action);
    file_menu->addAction(m_new_window_action);
    file_menu->addAction(m_new_private_window_action);
    file_menu->addAction(m_reopen_recently_closed_tab_action);
    if (for_browser_window == ForBrowserWindow::Yes) {
        file_menu->addAction(m_close_current_tab_action);
        file_menu->addAction(m_close_current_window_action);
        dismiss_menu_on_tab_selection_change(*file_menu);
    }
    file_menu->addSeparator();
    file_menu->addAction(m_open_file_action);
    if (for_browser_window == ForBrowserWindow::Yes)
        file_menu->addAction(m_focus_location_action);
    file_menu->addAction(m_open_downloads_action);
    file_menu->addAction(m_open_extensions_action);
    file_menu->addSeparator();
    file_menu->addAction(m_quit_action);

    auto* edit_menu = menu_bar->addMenu("&Edit");
    if (for_browser_window == ForBrowserWindow::Yes) {
        edit_menu->addAction(m_undo_action);
        edit_menu->addAction(m_redo_action);
        edit_menu->addSeparator();
    }
    edit_menu->addAction(m_cut_selection_action);
    edit_menu->addAction(m_copy_selection_action);
    edit_menu->addAction(m_paste_action);
    edit_menu->addAction(m_paste_and_match_style_action);
    edit_menu->addAction(m_select_all_action);
    edit_menu->addSeparator();
    if (for_browser_window == ForBrowserWindow::Yes) {
        edit_menu->addAction(m_find_in_page_action);
        edit_menu->addAction(m_find_next_action);
        edit_menu->addAction(m_find_previous_action);
        edit_menu->addSeparator();
    }
    edit_menu->addAction(m_open_settings_action);

    auto* view_menu = menu_bar->addMenu("&View");
    if (for_browser_window == ForBrowserWindow::Yes) {
        view_menu->addAction(m_open_next_tab_action);
        view_menu->addAction(m_open_previous_tab_action);
        view_menu->addAction(m_search_tabs_action);
        view_menu->addSeparator();

        view_menu->addAction(m_toggle_sidebar_action);
        view_menu->addSeparator();

        view_menu->addAction(m_reload_action);
        view_menu->addAction(m_reload_bypassing_cache_action);
        view_menu->addAction(m_stop_action);
        // The menu stops the load of the tab it was opened over, so it's only enabled while that tab is loading.
        QObject::connect(view_menu, &QMenu::aboutToShow, view_menu, [this]() {
            auto* tab = Application::the().active_tab();
            m_stop_action->setEnabled(tab && tab->view().is_loading());
        });
        view_menu->addSeparator();

        view_menu->addAction(m_move_focus_action);
        view_menu->addSeparator();

        auto* zoom_menu = view_menu->addMenu("&Zoom");
        zoom_menu->addAction(m_zoom_in_action);
        zoom_menu->addAction(m_zoom_out_action);
        zoom_menu->addAction(m_reset_zoom_action);

        // The translation menu is the active tab's, so it's filled in as it opens.
        if (Application::the().has_translator()) {
            auto* translation_menu = view_menu->addMenu("&Translation");

            QObject::connect(translation_menu, &QMenu::aboutToShow, translation_menu, [this, translation_menu]() {
                if (auto* tab = active_tab())
                    tab->view().populate_translation_menu(*translation_menu);
                else
                    translation_menu->clear();
            });
        }
        view_menu->addSeparator();
    }
    view_menu->addMenu("Color Scheme")->addActions(m_color_scheme_actions->actions());
    view_menu->addMenu("Contrast")->addActions(m_contrast_actions->actions());
    view_menu->addMenu("Motion")->addActions(m_motion_actions->actions());
    view_menu->addSeparator();

    if constexpr (show_menu_bar_option_available())
        view_menu->addAction(m_toggle_menu_bar_action);

    menu_bar->addMenu(bookmarks_menu());
    menu_bar->addMenu(history_menu());
    if (for_browser_window == ForBrowserWindow::Yes) {
        menu_bar->addMenu(inspect_menu());
        menu_bar->addMenu(debug_menu());
    } else {
        // The Task Manager needs no browser window, so it can be opened while none is focused, such as right after
        // it was closed.
        auto* inspect_menu = menu_bar->addMenu("&Inspect");
        inspect_menu->addAction(m_open_task_manager_action);
    }
    menu_bar->addMenu(help_menu());

    return menu_bar;
}

void Application::add_global_application_actions(QWidget& parent)
{
    parent.addAction(m_new_tab_action);
    parent.addAction(m_new_window_action);
    parent.addAction(m_new_private_window_action);
    parent.addAction(m_reopen_recently_closed_tab_action);
    parent.addAction(m_close_current_tab_action);
    parent.addAction(m_close_current_window_action);
    parent.addAction(m_open_next_tab_action);
    parent.addAction(m_open_previous_tab_action);
    parent.addAction(m_search_tabs_action);
    parent.addAction(m_move_focus_action);
    parent.addAction(m_open_file_action);
    parent.addAction(m_open_settings_action);
    parent.addAction(m_open_downloads_action);
    if (m_bookmarks)
        parent.addAction(m_bookmarks->toggle_bookmark_bar_action());
    parent.addAction(m_toggle_sidebar_action);
    parent.addAction(m_focus_location_action);
    parent.addAction(m_navigate_back_action);
    parent.addAction(m_navigate_forward_action);
    parent.addAction(m_navigate_home_action);
    parent.addAction(m_reload_action);
    parent.addAction(m_reload_bypassing_cache_action);
    parent.addAction(m_find_in_page_action);
    parent.addAction(m_find_next_action);
    parent.addAction(m_find_previous_action);
    parent.addAction(m_zoom_in_action);
    parent.addAction(m_zoom_out_action);
    parent.addAction(m_reset_zoom_action);
    parent.addAction(m_quit_action);
}

// The window of an extension has only the page to act on.
void Application::add_extension_window_actions(QWidget& parent)
{
    parent.addAction(m_close_current_tab_action);
    parent.addAction(m_close_current_window_action);
    parent.addAction(m_reload_action);
    parent.addAction(m_reload_bypassing_cache_action);
    parent.addAction(m_zoom_in_action);
    parent.addAction(m_zoom_out_action);
    parent.addAction(m_reset_zoom_action);
    parent.addAction(m_quit_action);
}

// Keys that are about the browser window or its page work on those of the inspected tab.
void Application::add_devtools_window_actions(QWidget& parent)
{
    add_global_application_actions(parent);
    // The menus have these in a browser window.
    parent.addActions({ m_undo_action, m_redo_action, m_cut_selection_action, m_copy_selection_action, m_paste_action, m_paste_and_match_style_action, m_select_all_action });
    parent.addActions({ m_toggle_developer_tools_action, m_select_element_action, m_toggle_console_action, m_view_source_action, m_open_task_manager_action });
    parent.addActions(m_bookmarks->actions_with_shortcuts());
    parent.addActions({ m_history_action, m_clear_data_action });
}

void Application::for_each_application_shortcut(Function<void(QAction*, QList<QKeySequence> const&)> const& visit) const
{
    visit(m_new_tab_action, { QKeySequence(Qt::CTRL | Qt::Key_T) });
    visit(m_new_window_action, QKeySequence::keyBindings(QKeySequence::StandardKey::New));
    visit(m_new_private_window_action, { QKeySequence(Qt::CTRL | Qt::SHIFT | Qt::Key_N) });
    visit(m_reopen_recently_closed_tab_action, { QKeySequence(Qt::CTRL | Qt::SHIFT | Qt::Key_T) });
    auto close_tab_shortcuts = QKeySequence::keyBindings(QKeySequence::StandardKey::Close);
#if !defined(AK_OS_MACOS)
    QKeySequence control_f4(Qt::CTRL | Qt::Key_F4);
    if (!close_tab_shortcuts.contains(control_f4))
        close_tab_shortcuts.append(control_f4);
#endif
    visit(m_close_current_tab_action, close_tab_shortcuts);
    visit(m_close_current_window_action, { QKeySequence(Qt::CTRL | Qt::SHIFT | Qt::Key_W) });
    visit(m_open_next_tab_action, {
                                      QKeySequence(Qt::CTRL | Qt::Key_PageDown),
                                      QKeySequence(Qt::CTRL | Qt::Key_Tab),
#if defined(AK_OS_MACOS)
                                      QKeySequence(Qt::META | Qt::Key_Tab),
                                      QKeySequence(Qt::CTRL | Qt::SHIFT | Qt::Key_BracketRight),
                                      QKeySequence(Qt::CTRL | Qt::ALT | Qt::Key_Right),
#endif
                                  });
    visit(m_open_previous_tab_action, {
                                          QKeySequence(Qt::CTRL | Qt::Key_PageUp),
                                          QKeySequence(Qt::CTRL | Qt::SHIFT | Qt::Key_Tab),
#if defined(AK_OS_MACOS)
                                          QKeySequence(Qt::META | Qt::SHIFT | Qt::Key_Tab),
                                          QKeySequence(Qt::CTRL | Qt::SHIFT | Qt::Key_BracketLeft),
                                          QKeySequence(Qt::CTRL | Qt::ALT | Qt::Key_Left),
#endif
                                      });
    visit(m_search_tabs_action, { QKeySequence(Qt::CTRL | Qt::SHIFT | Qt::Key_A) });
    visit(m_open_file_action, { QKeySequence(QKeySequence::StandardKey::Open) });
#if defined(AK_OS_MACOS)
    visit(m_open_settings_action, { QKeySequence(QKeySequence::StandardKey::Preferences) });
    visit(m_open_downloads_action, { QKeySequence(Qt::CTRL | Qt::ALT | Qt::Key_L) });
    visit(m_history_action, { QKeySequence(Qt::CTRL | Qt::Key_Y) });
    visit(m_clear_data_action, { QKeySequence(Qt::CTRL | Qt::SHIFT | Qt::Key_Backspace) });
#else
    visit(m_open_settings_action, { QKeySequence(Qt::CTRL | Qt::Key_Comma) });
    visit(m_open_downloads_action, { QKeySequence(Qt::CTRL | Qt::Key_J) });
    visit(m_history_action, { QKeySequence(Qt::CTRL | Qt::Key_H) });
    visit(m_clear_data_action, { QKeySequence(Qt::CTRL | Qt::SHIFT | Qt::Key_Delete) });
#endif
    visit(m_navigate_back_action, QKeySequence::keyBindings(QKeySequence::StandardKey::Back));
    visit(m_navigate_forward_action, QKeySequence::keyBindings(QKeySequence::StandardKey::Forward));
#if defined(AK_OS_MACOS)
    visit(m_navigate_home_action, { QKeySequence(Qt::CTRL | Qt::SHIFT | Qt::Key_H) });
#else
    visit(m_navigate_home_action, { QKeySequence(Qt::ALT | Qt::Key_Home) });
#endif
    visit(m_reload_action, { QKeySequence(Qt::CTRL | Qt::Key_R), QKeySequence(Qt::Key_F5) });
#if defined(AK_OS_MACOS)
    visit(m_reload_bypassing_cache_action, { QKeySequence(Qt::CTRL | Qt::SHIFT | Qt::Key_R), QKeySequence(Qt::CTRL | Qt::ALT | Qt::Key_R) });
#else
    visit(m_reload_bypassing_cache_action, { QKeySequence(Qt::CTRL | Qt::SHIFT | Qt::Key_R), QKeySequence(Qt::CTRL | Qt::Key_F5) });
#endif
    visit(m_stop_action, { QKeySequence(Qt::Key_Escape) });
    visit(m_focus_location_action, { QKeySequence(Qt::CTRL | Qt::Key_L), QKeySequence(Qt::ALT | Qt::Key_D) });
    visit(m_move_focus_action, { QKeySequence(Qt::Key_F6) });
#if defined(AK_OS_MACOS)
    visit(m_toggle_sidebar_action, { QKeySequence(Qt::CTRL | Qt::ALT | Qt::Key_S) });
#else
    visit(m_toggle_sidebar_action, { QKeySequence(Qt::CTRL | Qt::SHIFT | Qt::Key_S) });
#endif
    visit(m_find_in_page_action, QKeySequence::keyBindings(QKeySequence::StandardKey::Find));
    visit(m_find_next_action, QKeySequence::keyBindings(QKeySequence::StandardKey::FindNext));
    visit(m_find_previous_action, QKeySequence::keyBindings(QKeySequence::StandardKey::FindPrevious));
    auto zoom_in_shortcuts = QKeySequence::keyBindings(QKeySequence::StandardKey::ZoomIn);
    if (auto shortcut = QKeySequence(Qt::CTRL | Qt::Key_Equal); !zoom_in_shortcuts.contains(shortcut))
        zoom_in_shortcuts.append(move(shortcut));
    visit(m_zoom_in_action, zoom_in_shortcuts);
    visit(m_zoom_out_action, { QKeySequence(QKeySequence::StandardKey::ZoomOut) });
    visit(m_reset_zoom_action, { QKeySequence(Qt::CTRL | Qt::Key_0) });
    visit(m_undo_action, { QKeySequence(QKeySequence::StandardKey::Undo) });
    visit(m_redo_action, QKeySequence::keyBindings(QKeySequence::StandardKey::Redo));
    visit(m_copy_selection_action, { QKeySequence(QKeySequence::StandardKey::Copy) });
    visit(m_cut_selection_action, { QKeySequence(QKeySequence::StandardKey::Cut) });
    visit(m_paste_action, { QKeySequence(QKeySequence::StandardKey::Paste) });
#if defined(AK_OS_MACOS)
    visit(m_paste_and_match_style_action, { QKeySequence(Qt::CTRL | Qt::ALT | Qt::SHIFT | Qt::Key_V), QKeySequence(Qt::CTRL | Qt::SHIFT | Qt::Key_V) });
#else
    visit(m_paste_and_match_style_action, { QKeySequence(Qt::CTRL | Qt::SHIFT | Qt::Key_V) });
#endif
    visit(m_select_all_action, { QKeySequence(QKeySequence::StandardKey::SelectAll) });
#if defined(AK_OS_MACOS)
    visit(m_view_source_action, { QKeySequence(Qt::CTRL | Qt::ALT | Qt::Key_U) });
#else
    visit(m_view_source_action, { QKeySequence(Qt::CTRL | Qt::Key_U) });
#endif
#if defined(AK_OS_MACOS)
    visit(m_toggle_developer_tools_action, { QKeySequence(Qt::CTRL | Qt::ALT | Qt::Key_I), QKeySequence(Qt::CTRL | Qt::SHIFT | Qt::Key_I), QKeySequence(Qt::Key_F12) });
    visit(m_select_element_action, { QKeySequence(Qt::CTRL | Qt::ALT | Qt::Key_C), QKeySequence(Qt::CTRL | Qt::SHIFT | Qt::Key_C) });
    visit(m_toggle_console_action, { QKeySequence(Qt::CTRL | Qt::ALT | Qt::Key_J) });
#else
    visit(m_toggle_developer_tools_action, { QKeySequence(Qt::CTRL | Qt::SHIFT | Qt::Key_I), QKeySequence(Qt::Key_F12) });
    visit(m_select_element_action, { QKeySequence(Qt::CTRL | Qt::SHIFT | Qt::Key_C) });
    visit(m_toggle_console_action, { QKeySequence(Qt::CTRL | Qt::SHIFT | Qt::Key_J) });
#endif
    visit(m_open_task_manager_action, { QKeySequence(Qt::CTRL | Qt::SHIFT | Qt::Key_M) });
    visit(m_quit_action, QKeySequence::keyBindings(QKeySequence::StandardKey::Quit));
}

Vector<String> Application::browser_shortcuts() const
{
    Vector<String> shortcuts;
    auto append = [&](QKeySequence const& sequence) {
        if (auto text = extension_shortcut_for_key_sequence(sequence); !text.isEmpty())
            shortcuts.append(ak_string_from_qstring(text));
    };
    for_each_application_shortcut([&](QAction*, QList<QKeySequence> const& sequences) {
        for (auto const& sequence : sequences)
            append(sequence);
    });
    for (auto const& sequence : Bookmarks::shortcuts())
        append(sequence);
    for (auto const& sequence : BrowserWindow::window_shortcuts())
        append(sequence);
#if defined(AK_OS_MACOS)
    append(hide_application_shortcut);
#endif
    return shortcuts;
}

QSet<QKeySequence> Application::shortcuts_for_window(QWidget const& window) const
{
    QSet<QKeySequence> keys;
    auto add_actions = [&](QList<QAction*> const& actions) {
        for (auto* action : actions) {
            for (auto const& key : action->shortcuts())
                keys.insert(key);
        }
    };
    auto collect = [&](QObject const& owner) {
        add_actions(owner.findChildren<QAction*>());
        for (auto* shortcut : owner.findChildren<QShortcut*>()) {
            for (auto const& key : shortcut->keys())
                keys.insert(key);
        }
    };
    collect(*qApp);
    collect(*m_application_menu_owner);
    collect(window);
    add_actions(window.actions());
    add_actions(m_bookmarks_menu->actions());
    return keys;
}

void Application::create_application_actions(PageOptions const& options)
{
    m_bookmarks_menu = &m_bookmarks->create_menu(*m_application_menu_owner);
    m_history_menu = ChromeStyle::create_width_limited_menu("Hi&story", *m_application_menu_owner);
    m_inspect_menu = new QMenu("&Inspect", m_application_menu_owner);
    m_debug_menu = new QMenu("Debu&g", m_application_menu_owner);
    m_help_menu = new QMenu("&Help", m_application_menu_owner);

    auto make_action = [&](StringView text, Function<void()> callback = {}) {
        return create_action(*m_application_menu_owner, text, move(callback));
    };

    // These are about a browser window, which the user gets to see if they are in a window of developer tools.
    auto make_browser_window_action = [&](StringView text, Function<void()> callback) {
        return make_action(text, [this, callback = move(callback)]() {
            leave_devtools_window();
            callback();
        });
    };

    m_new_tab_action = make_browser_window_action("New &Tab"sv, [this]() { open_new_tab(); });

    m_new_window_action = make_action("New &Window"sv, [this]() { open_new_window(WebView::IsPrivate::No); });

    m_new_private_window_action = make_action("New Pri&vate Window"sv, [this]() { open_new_window(WebView::IsPrivate::Yes); });

    m_reopen_recently_closed_tab_action = make_browser_window_action("&Reopen Closed Tab"sv, [this]() { reopen_recently_closed_tab(active_window_if_any()); });
    update_reopen_recently_closed_actions();

    m_close_current_tab_action = make_action("&Close Current Tab"sv, [this]() {
        if (auto* window = DevToolsWindow::active()) {
            window->close();
            return;
        }
        if (auto* window = active_extension_window()) {
            window->close();
            return;
        }

        auto* tab = active_tab();
        if (!tab)
            return;

        // The keyboard shortcut never closes a pinned tab: It selects the first unpinned tab instead. Choosing the
        // menu item still closes the tab.
        auto from_keyboard = QGuiApplication::keyboardModifiers() & (Qt::ControlModifier | Qt::MetaModifier);
        if (tab->is_pinned() && from_keyboard) {
            active_window_if_any()->activate_first_unpinned_tab();
            return;
        }

        tab->request_close();
    });

    m_close_current_window_action = make_action("Close Current Win&dow"sv, [this]() {
        if (auto* window = DevToolsWindow::active())
            window->close();
        else if (auto* window = active_extension_window())
            window->close();
        else if (auto* window = active_window_if_any())
            window->close();
    });

    m_open_next_tab_action = make_browser_window_action("Open &Next Tab"sv, [this]() {
        if (auto* window = active_window_if_any())
            window->open_next_tab();
    });

    m_open_previous_tab_action = make_browser_window_action("Open &Previous Tab"sv, [this]() {
        if (auto* window = active_window_if_any())
            window->open_previous_tab();
    });

    m_search_tabs_action = make_browser_window_action("&Search Tabs…"sv, [this]() {
        if (auto* window = active_window_if_any())
            window->show_all_tabs();
    });

    m_open_file_action = make_browser_window_action("&Open File…"sv, [this]() { open_file(); });

    m_open_settings_action = make_action("Settings"sv, [this]() { activate_or_open_tab_with_url(URL::about_settings()); });
    m_open_settings_action->setMenuRole(QAction::PreferencesRole);

    m_open_downloads_action = make_action("Downloads"sv, [this]() { activate_or_open_tab_with_url(URL::about_downloads()); });

    m_open_extensions_action = make_action("Extensions"sv, [this]() { activate_or_open_tab_with_url(URL::about_extensions()); });

    m_navigate_back_action = make_action("Back"sv, on_active_view([](auto& view) { view.traverse_the_history_by_delta(-1); }));

    m_navigate_forward_action = make_action("Forward"sv, on_active_view([](auto& view) { view.traverse_the_history_by_delta(+1); }));

    m_navigate_home_action = make_action("Home"sv, on_active_view([](auto& view) {
        view.load_from_user_input(Application::settings().new_tab_page_url());
        view.setFocus();
    }));

    m_reload_action = make_action("Reload"sv, reload_active_view(WebView::BypassCache::No));

    m_reload_bypassing_cache_action = make_action("Reload Without Cache"sv, reload_active_view(WebView::BypassCache::Yes));

    // A held key reloads once, rather than also each document that the reload brings.
    m_reload_action->setAutoRepeat(false);
    m_reload_bypassing_cache_action->setAutoRepeat(false);

    // Esc only labels the item. The page view stops a load on Esc itself, after the node picker has had its chance at
    // the key, so it isn't a window-wide shortcut that would take Esc from every widget.
    m_stop_action = make_action("&Stop"sv, [this]() {
        if (auto* tab = active_tab(); tab && tab->view().is_loading())
            tab->view().stop_loading();
    });
    m_stop_action->setShortcutContext(Qt::WidgetShortcut);

    m_focus_location_action = make_browser_window_action("Open &Location…"sv, [this]() {
        if (auto* tab = active_tab())
            tab->focus_location_editor();
    });

    m_move_focus_action = make_action("Move &Focus Between Toolbar and Page"sv, [this]() {
        if (auto* window = DevToolsWindow::active()) {
            auto& tab = window->tab();
            tab.activate_with_window();
            tab.view().setFocus(Qt::ShortcutFocusReason);
            return;
        }
        if (auto* window = active_window_if_any())
            window->move_focus_between_chrome_and_page();
    });

    m_toggle_sidebar_action = make_browser_window_action("Show Sidebar"sv, [this]() {
        if (auto* window = active_window_if_any())
            window->toggle_sidebar();
    });
    update_vertical_tabs_action();

    m_toggle_menu_bar_action = make_action("Show Menu Bar"sv, []() {
        auto appearance = settings().appearance();
        appearance.show_menu_bar = !appearance.show_menu_bar;
        settings().set_appearance(appearance);
    });
    m_toggle_menu_bar_action->setCheckable(true);
    m_toggle_menu_bar_action->setChecked(settings().appearance().show_menu_bar);

    m_find_in_page_action = make_action("&Find in Page…"sv);
    QObject::connect(m_find_in_page_action, &QAction::triggered, m_application_menu_owner.ptr(), [this]() {
        leave_devtools_window();
        if (auto* window = active_window_if_any())
            window->show_find_in_page();
    });

    m_find_next_action = make_action("Find &Next"sv);
    QObject::connect(m_find_next_action, &QAction::triggered, m_application_menu_owner.ptr(), [this]() {
        leave_devtools_window();
        if (auto* tab = active_tab())
            tab->find_next();
    });

    m_find_previous_action = make_action("Find Pre&vious"sv);
    QObject::connect(m_find_previous_action, &QAction::triggered, m_application_menu_owner.ptr(), [this]() {
        leave_devtools_window();
        if (auto* tab = active_tab())
            tab->find_previous();
    });

    m_zoom_in_action = make_action("Zoom In"sv, zoom_active_view(WebView::DocumentCommand::ZoomIn, [](auto& view) { view.zoom_in(); }));

    m_zoom_out_action = make_action("Zoom Out"sv, zoom_active_view(WebView::DocumentCommand::ZoomOut, [](auto& view) { view.zoom_out(); }));

    m_reset_zoom_action = make_action("Reset Zoom"sv, zoom_active_view(WebView::DocumentCommand::ResetZoom, [](auto& view) { view.reset_zoom(); }));

    m_undo_action = make_action("Undo"sv,
        on_focused_text_field_or_active_view(
            WebView::DocumentCommand::Undo,
            [](auto& text_field) { text_field.undo(); },
            [](auto& view) { HubConnection::the().async_view_undo(view.view_id()); }));

    m_redo_action = make_action("Redo"sv,
        on_focused_text_field_or_active_view(
            WebView::DocumentCommand::Redo,
            [](auto& text_field) { text_field.redo(); },
            [](auto& view) { HubConnection::the().async_view_redo(view.view_id()); }));

    m_copy_selection_action = make_action("Copy"sv,
        on_focused_text_field_or_active_view(
            WebView::DocumentCommand::CopySelection,
            [](auto& text_field) {
                if (auto* location_edit = qobject_cast<LocationEdit*>(&text_field)) {
                    location_edit->copy_selected_text();
                } else {
                    text_field.copy();
                }
            },
            [](auto& view) { view.copy_selection(); }));

    m_cut_selection_action = make_action("Cut"sv,
        on_focused_text_field_or_active_view(
            WebView::DocumentCommand::CutSelection,
            [](auto& text_field) {
                if (auto* location_edit = qobject_cast<LocationEdit*>(&text_field)) {
                    location_edit->cut_selected_text();
                } else {
                    text_field.cut();
                }
            },
            [](auto& view) { view.cut_selection(); }));

    auto paste_text_field = [](auto& text_field) {
        // With no text on the clipboard, QLineEdit::paste() would delete the selected text.
        if (!QApplication::clipboard()->text().isEmpty())
            text_field.paste();
    };

    m_paste_action = make_action("Paste"sv,
        on_focused_text_field_or_active_view(
            WebView::DocumentCommand::Paste,
            paste_text_field,
            [](auto& view) { view.paste(Web::Clipboard::PasteMode::AllMimeTypes); }));

    m_paste_and_match_style_action = make_action("Paste and Match Style"sv,
        on_focused_text_field_or_active_view(
            WebView::DocumentCommand::PasteAndMatchStyle,
            [paste_text_field](auto& text_field) {
                // QPlainTextEdit::paste() formats Markdown from the clipboard, so insert its plain text directly instead.
                if constexpr (IsSame<decltype(text_field), QPlainTextEdit&>) {
                    if (auto text = QApplication::clipboard()->text(); !text.isEmpty())
                        text_field.insertPlainText(text);
                } else {
                    paste_text_field(text_field);
                }
            },
            [](auto& view) { view.paste(Web::Clipboard::PasteMode::PlainTextOnly); }));

    m_select_all_action = make_action("Select All"sv,
        on_focused_text_field_or_active_view(
            WebView::DocumentCommand::SelectAll,
            [](auto& text_field) { text_field.selectAll(); },
            [](auto& view) { view.select_all(); }));

    // QAction has no roles for these, and their shortcuts work in native dialogs on macOS only if Qt recognizes the text.
    for (auto* action : { m_cut_selection_action, m_copy_selection_action, m_paste_action, m_select_all_action })
        action->setMenuRole(QAction::TextHeuristicRole);

    auto add_developer_tools_action = [&](StringView text, Tab::DevToolsRequest request) {
        auto* action = add_menu_action(*m_inspect_menu, text, [this, request]() {
            if (auto* tab = active_tab(); tab && !active_extension_window())
                tab->request_devtools(request);
        });
        // A held key opens the tools once, rather than also closing them again.
        action->setAutoRepeat(false);
        return action;
    };
    m_toggle_developer_tools_action = add_developer_tools_action("Developer Tools"sv, Tab::DevToolsRequest::Toggle);
    m_select_element_action = add_developer_tools_action("Select an Element"sv, Tab::DevToolsRequest::SelectElement);
    m_toggle_console_action = add_developer_tools_action("JavaScript Console"sv, Tab::DevToolsRequest::ToggleConsole);
    m_inspect_menu->addSeparator();

    m_view_source_action = add_menu_action(*m_inspect_menu, "View Page Source"sv, on_active_view_for_document(WebView::DocumentCommand::ViewSource, [](auto& view) {
        Application::the().leave_devtools_window();
        view.view_source();
    }));

    m_open_task_manager_action = add_menu_action(*m_inspect_menu, "Open Task Manager"sv, [this]() { show_process_manager(); });
    m_inspect_menu->addSeparator();

    m_allow_remote_debugging_action = add_checkable_menu_action(*m_inspect_menu, "Allow Remote Debugging"sv, [this](bool) {
        // NB: The check mark waits for the Hub, which may not get the port.
        update_allow_remote_debugging_action(m_devtools_port.has_value());
        HubConnection::the().async_toggle_devtools_enabled();
    });
    update_allow_remote_debugging_action(options.devtools_enabled);

    m_quit_action = make_action("&Quit"sv, [this]() { quit(); });
    m_quit_action->setMenuRole(QAction::QuitRole);

    create_history_actions();
    for_each_application_shortcut([](QAction* action, QList<QKeySequence> const& shortcuts) {
        action->setShortcuts(shortcuts);
    });
    create_view_actions();
    create_debug_actions(options);
    create_help_actions();

    update_actions_for_active_view();
    QObject::connect(qApp, &QApplication::focusChanged, m_application_menu_owner, [this]() { update_actions_for_active_view(); });
}

void Application::create_view_actions()
{
    auto add_preference_action = [](QActionGroup& group, StringView text, Function<void()> callback) {
        auto* action = create_action(group, text, move(callback));
        action->setCheckable(true);
    };

    auto set_website_color_scheme = [](WebView::ThemePreference color_scheme) {
        return [color_scheme]() {
            auto appearance = Application::settings().appearance();
            appearance.website_color_scheme = color_scheme;
            Application::settings().set_appearance(appearance);
        };
    };

    m_color_scheme_actions = new QActionGroup(m_application_menu_owner);
    add_preference_action(*m_color_scheme_actions, "Auto"sv, set_website_color_scheme(WebView::ThemePreference::System));
    add_preference_action(*m_color_scheme_actions, "Dark"sv, set_website_color_scheme(WebView::ThemePreference::Dark));
    add_preference_action(*m_color_scheme_actions, "Light"sv, set_website_color_scheme(WebView::ThemePreference::Light));
    update_website_color_scheme_actions();

    auto set_contrast = [](Web::CSS::PreferredContrast contrast) {
        return [contrast]() { HubConnection::the().async_set_preferred_contrast(contrast); };
    };

    m_contrast_actions = new QActionGroup(m_application_menu_owner);
    add_preference_action(*m_contrast_actions, "Auto"sv, set_contrast(Web::CSS::PreferredContrast::Auto));
    add_preference_action(*m_contrast_actions, "Less"sv, set_contrast(Web::CSS::PreferredContrast::Less));
    add_preference_action(*m_contrast_actions, "More"sv, set_contrast(Web::CSS::PreferredContrast::More));
    add_preference_action(*m_contrast_actions, "No Preference"sv, set_contrast(Web::CSS::PreferredContrast::NoPreference));
    m_contrast_actions->actions().first()->setChecked(true);

    auto set_motion = [](Web::CSS::PreferredMotion motion) {
        return [motion]() { HubConnection::the().async_set_preferred_motion(motion); };
    };

    m_motion_actions = new QActionGroup(m_application_menu_owner);
    add_preference_action(*m_motion_actions, "Auto"sv, set_motion(Web::CSS::PreferredMotion::Auto));
    add_preference_action(*m_motion_actions, "Reduce"sv, set_motion(Web::CSS::PreferredMotion::Reduce));
    add_preference_action(*m_motion_actions, "No Preference"sv, set_motion(Web::CSS::PreferredMotion::NoPreference));
    m_motion_actions->actions().first()->setChecked(true);
}

void Application::create_history_actions()
{
    m_history_action = add_menu_action(*m_history_menu, "View History"sv, [this]() { activate_or_open_tab_with_url(URL::about_history()); });

    m_clear_data_action = add_menu_action(*m_history_menu, "Clear Browsing Data…"sv, [this]() {
        auto url = URL::about_settings();
        url.set_fragment("clearBrowsingData"sv);
        activate_or_open_tab_with_url(url);
    });

    add_history_navigation_actions(*m_history_menu, *m_navigate_back_action, *m_navigate_forward_action, *m_navigate_home_action);

    QObject::connect(m_history_menu, &QMenu::aboutToShow, m_history_menu, [this]() {
        auto* tab = active_tab();
        update_history_menu(*m_history_menu, tab ? &tab->view() : nullptr);
    });
}

void Application::create_debug_actions(PageOptions const& options)
{
    auto& settings = Application::settings();
    m_debug_menu->menuAction()->setVisible(settings.config_variable_as_bool(WebView::ConfigVariableID::ShowAdvancedDebugMenu));

    auto debug_request = [](StringView request) {
        return on_active_view([request](auto& view) {
            HubConnection::the().async_view_debug_request(view.view_id(), request, {});
        });
    };

    auto add_switch = [&](StringView name, bool checked, Function<void(bool)> callback) {
        auto* action = add_checkable_menu_action(*m_debug_menu, name, move(callback));
        action->setChecked(checked);
        return action;
    };

    add_switch("Show Line Box Borders"sv, false, [](bool shows) {
        HubConnection::the().async_set_shows_line_box_borders(shows);
    });
    add_switch("Show Caret Hit Test Debug Overlay"sv, false, [](bool shows) {
        HubConnection::the().async_set_shows_caret_hit_test_debug_overlay(shows);
    });

    auto shows_compositor_layers = Core::Environment::has("LADYBIRD_SHOW_COMPOSITOR_LAYERS"sv);
    m_show_compositor_layers_action = add_switch("Show Compositor Layers and Tiles"sv, shows_compositor_layers, [this](bool shows) {
        set_shows_compositor_layers(shows);
    });
    if (shows_compositor_layers) {
        // The window that lists the layers opens once the application runs.
        QTimer::singleShot(0, [this]() { set_shows_compositor_layers(true); });
    }

    m_show_tab_performance_monitor_action = add_switch("Show Tab Performance Monitor"sv, settings.config_variable_as_bool(WebView::ConfigVariableID::ShowTabPerformanceMonitor), [](bool checked) {
        Application::settings().set_config_variable(WebView::ConfigVariableID::ShowTabPerformanceMonitor, checked);
    });
    m_debug_menu->addSeparator();

    add_menu_action(*m_debug_menu, "Report Leaked Documents"sv, debug_request("report-leaked-documents"sv));
    add_menu_action(*m_debug_menu, "Dump GC Graph"sv, on_active_view([](auto& view) {
        HubConnection::the().async_view_dump_gc_graph(view.view_id());
    }));
    add_menu_action(*m_debug_menu, "Collect Garbage"sv, debug_request("collect-garbage"sv));
    add_menu_action(*m_debug_menu, "Crash Current Page"sv, debug_request("crash-current-page"sv));
    add_menu_action(*m_debug_menu, "Crash Compositor Process"sv, []() { HubConnection::the().async_crash_compositor_process(); });
    m_debug_menu->addSeparator();

    add_menu_action(*m_debug_menu, "Unload Page to Disk"sv, on_active_view([](auto& view) {
        HubConnection::the().async_view_unload_page_to_disk(view.view_id());
    }));
    add_menu_action(*m_debug_menu, "Load Unloaded Page"sv, on_active_view([](auto& view) {
        HubConnection::the().async_view_load_if_deferred(view.view_id());
    }));
    add_menu_action(*m_debug_menu, "Save Page Snapshot"sv, on_active_view([this](auto& view) {
        HubConnection::the().async_view_add_page_to_snapshot_list(view.view_id(), [this](IPC::ReplyOr<bool> was_added) {
            if (was_added.is_error() || !was_added.value())
                return;
            update_page_snapshot_menu();
            QToolTip::showText(QCursor::pos(), "Page snapshot saved", active_window_if_any());
        });
    }));
    m_page_snapshot_menu = m_debug_menu->addMenu("Load Page Snapshot");
    update_page_snapshot_menu();
    m_debug_menu->addSeparator();

    auto* spoof_user_agent_menu = m_debug_menu->addMenu("Spoof User Agent");
    auto* user_agent_group = new QActionGroup(spoof_user_agent_menu);

    auto add_user_agent = [&](StringView name, StringView user_agent) {
        auto* action = add_checkable_menu_action(
            *spoof_user_agent_menu,
            name,
            [user_agent](bool) { HubConnection::the().async_set_user_agent_string(user_agent); },
            user_agent_group);

        if (options.user_agent == user_agent)
            action->setChecked(true);
    };

    add_user_agent("Disabled"sv, Web::default_user_agent);
    for (auto const& user_agent : WebView::user_agents)
        add_user_agent(user_agent.key, user_agent.value);

    auto* navigator_compatibility_mode_menu = m_debug_menu->addMenu("Navigator Compatibility Mode");
    auto* navigator_group = new QActionGroup(navigator_compatibility_mode_menu);

    auto add_navigator_compatibility_mode = [&](StringView name, Web::NavigatorCompatibilityMode mode) {
        auto* action = add_checkable_menu_action(
            *navigator_compatibility_mode_menu,
            name,
            [mode](bool) { HubConnection::the().async_set_navigator_compatibility_mode(mode); },
            navigator_group);

        if (options.navigator_compatibility_mode == mode)
            action->setChecked(true);
    };

    add_navigator_compatibility_mode("Chrome"sv, Web::NavigatorCompatibilityMode::Chrome);
    add_navigator_compatibility_mode("Gecko"sv, Web::NavigatorCompatibilityMode::Gecko);
    add_navigator_compatibility_mode("WebKit"sv, Web::NavigatorCompatibilityMode::WebKit);
    m_debug_menu->addSeparator();

    add_switch("Enable Scripting"sv, options.scripting_enabled, [](bool enabled) {
        HubConnection::the().async_set_scripting_enabled(enabled);
    });
    add_switch("Block Pop-ups"sv, options.blocks_pop_ups, [](bool blocks) {
        HubConnection::the().async_set_blocks_pop_ups(blocks);
    });

    m_debug_menu->addSeparator();
#if defined(LADYBIRD_HAS_UPDATE_CHECK)
    add_menu_action(*m_debug_menu, "Simulate Available Update"sv, []() {
        HubConnection::the().async_check_for_updates(WebView::UpdateCheckTrigger::Debug);
    });
#endif
    add_menu_action(*m_debug_menu, "Simulate Restart After Update"sv, [this]() {
        offer_restart_after_update(WebView::UpdateCheckTrigger::Debug);
    });
}

void Application::update_page_snapshot_menu()
{
    HubConnection::the().async_list_page_snapshots([this](IPC::ReplyOr<String> reply) {
        m_page_snapshot_menu->clear();
        auto snapshots = reply.is_error() ? JsonArray {} : MUST(JsonValue::from_string(reply.value())).as_array();
        if (snapshots.is_empty()) {
            m_page_snapshot_menu->addAction("No Snapshots")->setEnabled(false);
            return;
        }

        snapshots.for_each([&](JsonValue const& value) {
            auto const& snapshot = value.as_object();
            auto saved_at = QDateTime::fromMSecsSinceEpoch(snapshot.get_i64("millisecondsSinceEpoch"sv).value_or(0));
            auto title = qstring_from_ak_string(snapshot.get_string("title"sv).value_or({}));
            if (title.isEmpty())
                title = qstring_from_ak_string(snapshot.get_string("url"sv).value_or({}));
            constexpr int longest_title = 60;
            if (title.size() > longest_title)
                title = title.left(longest_title) + QChar(0x2026);
            // NB: A single ampersand would mark the key that chooses the menu item.
            title.replace('&', "&&");

            auto is_of_this_build = snapshot.get_bool("isOfThisBuild"sv).value_or(false);
            auto size = QLocale().formattedDataSize(static_cast<qint64>(snapshot.get_u64("size"sv).value_or(0)));
            auto text = QString("%1  %2  (%3)").arg(QLocale().toString(saved_at, QLocale::ShortFormat), title, is_of_this_build ? size : "made by another build");
            auto* action = m_page_snapshot_menu->addAction(text);
            action->setEnabled(is_of_this_build);
            QObject::connect(action, &QAction::triggered, m_page_snapshot_menu, [this, name = snapshot.get_string("name"sv).value_or({})] {
                auto* existing_window = non_private_window_if_any();
                auto& window = existing_window ? *existing_window : open_new_window(WebView::IsPrivate::No);
                auto& tab = window.create_new_tab(Web::HTML::ActivateTab::Yes, BrowserWindow::TabLocation::after_current_tab());
                HubConnection::the().async_view_load_page_snapshot(tab.view().view_id(), name);
                window.bring_to_front();
            });
        });
        m_page_snapshot_menu->addSeparator();
        add_menu_action(*m_page_snapshot_menu, "Delete All Snapshots"sv, [this]() {
            HubConnection::the().async_remove_all_page_snapshots();
            update_page_snapshot_menu();
        });
    });
}

void Application::create_help_actions()
{
    auto* send_feedback_menu = m_help_menu->addMenu("Send Feedback");

    // A page of the Send Feedback menu opens next to the current tab, or in a new window while there is none.
    auto open_feedback_page = [this](URL::URL const& url) {
        if (auto* window = active_window_if_any()) {
            window->new_tab_from_url(url, Web::HTML::ActivateTab::Yes, BrowserWindow::TabLocation::after_current_tab());
            window->bring_to_front();
        } else {
            new_window({ url }, configuration_for_new_window());
        }
    };

    m_report_website_issue_action = add_menu_action(*send_feedback_menu, "Report Website Issue…"sv, on_active_view([](auto& view) {
        Application::the().leave_devtools_window();
        view.report_website_issue();
    }));
    add_menu_action(*send_feedback_menu, "Report a Bug…"sv, [this, open_feedback_page]() {
        open_feedback_page(new_bug_report_url());
    });
    m_review_crash_reports_action = add_menu_action(*send_feedback_menu, {}, [open_feedback_page]() {
        open_feedback_page(URL::about_crashes());
    });
    update_review_crash_reports_action();
    m_help_menu->addSeparator();

    auto* about_action = add_menu_action(*m_help_menu, "About " BROWSER_NAME ""sv, [this]() {
        activate_or_open_tab_with_url(URL::about_version());
    });
    about_action->setMenuRole(QAction::AboutRole);

#if defined(LADYBIRD_HAS_UPDATE_CHECK)
    auto* check_for_updates_action = add_menu_action(*m_help_menu, "Check for Updates…"sv, []() {
        HubConnection::the().async_check_for_updates(WebView::UpdateCheckTrigger::UserInitiated);
    });

    // On macOS, this moves the item into the application menu, below About Ladybird.
    check_for_updates_action->setMenuRole(QAction::ApplicationSpecificRole);
#endif
}

void Application::update_reopen_recently_closed_actions() const
{
    if (!m_reopen_recently_closed_tab_action)
        return;

    auto* active_window = active_window_if_any();
    auto& session = active_window ? active_window->session() : Application::session_store(WebView::IsPrivate::No);
    m_reopen_recently_closed_tab_action->setEnabled(session.has_closed_units());
}

void Application::update_review_crash_reports_action()
{
    if (!m_review_crash_reports_action)
        return;

    // Like the feedback panel, the menu offers the crash reports only while some are waiting.
    auto count = WebView::CrashReportOutbox::the().waiting_report_count();
    m_review_crash_reports_action->setText(qformatted("Crash Reports ({} to Review)", count));
    m_review_crash_reports_action->setVisible(count > 0);
}

void Application::update_actions_for_active_view() const
{
    if (!m_application_menu_owner || !m_navigate_back_action)
        return;

    auto* focused_widget = QApplication::focusWidget();
    auto* view = active_view();
    auto* edited_view = focused_devtools_view();
    if (!edited_view)
        edited_view = view;

    // The page's undo state says nothing about a focused text field, where these actions go instead.
    auto text_field_has_focus = is<QLineEdit>(focused_widget) || is<QPlainTextEdit>(focused_widget);

    m_navigate_back_action->setEnabled(view && view->can_navigate_back());
    m_navigate_forward_action->setEnabled(view && view->can_navigate_forward());
    m_undo_action->setEnabled(text_field_has_focus || (edited_view && edited_view->can_undo()));
    m_redo_action->setEnabled(text_field_has_focus || (edited_view && edited_view->can_redo()));
    m_view_source_action->setEnabled(!view || view->can_view_source());
    m_report_website_issue_action->setEnabled(view && view->can_report_website_issue());
}

void Application::update_allow_remote_debugging_action(bool enabled)
{
    m_allow_remote_debugging_action->setChecked(enabled);
}

void Application::update_website_color_scheme_actions()
{
    auto preference = Application::settings().appearance().website_color_scheme;
    auto index = preference == WebView::ThemePreference::System ? 0 : (preference == WebView::ThemePreference::Dark ? 1 : 2);
    m_color_scheme_actions->actions()[index]->setChecked(true);
}

void Application::update_vertical_tabs_action() const
{
    auto const& tab_settings = Application::settings().tab_settings();
    auto* window = active_window_if_any();

    m_toggle_sidebar_action->setVisible(tab_settings.vertical_tabs_enabled);

    auto expanded = window ? window->is_sidebar_expanded() : tab_settings.vertical_tabs_expanded;
    m_toggle_sidebar_action->setText(expanded ? "Hide Sidebar" : "Show Sidebar");
    m_toggle_sidebar_action->setToolTip(m_toggle_sidebar_action->text());
}

}
