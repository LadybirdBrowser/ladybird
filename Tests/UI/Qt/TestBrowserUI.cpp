/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "../../LibWebView/PageServer.h"
#include "BrowserTest.h"
#include <AK/AnyOf.h>
#include <AK/ScopeGuard.h>
#include <AK/TemporaryChange.h>
#include <Hub/LaunchArguments.h>
#include <LibCore/File.h>
#include <LibCore/Promise.h>
#include <LibFileSystem/FileSystem.h>
#include <LibGfx/Bitmap.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibURL/InternalURLs.h>
#include <LibURL/Parser.h>
#include <LibURL/URL.h>
#include <LibWebView/BrowserProcess.h>
#include <Tests/LibWebView/PageServer.h>
#include <UI/Qt/Application.h>
<<<<<<< HEAD
#include <UI/Qt/BookmarkStore.h>
=======
#include <UI/Qt/BackgroundTabLoader.h>
>>>>>>> 9878285b8 (UI/Qt: Size background tabs as soon as they get a view)
#include <UI/Qt/Bookmarks.h>
#include <UI/Qt/BrowserWindow.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/DialogLifetime.h>
#include <UI/Qt/ExtensionInstall.h>
#include <UI/Qt/ExtensionPopover.h>
#include <UI/Qt/ExtensionSidePanel.h>
#include <UI/Qt/ExtensionWindow.h>
#include <UI/Qt/HubConnection.h>
#include <UI/Qt/JavaScriptDialog.h>
#include <UI/Qt/LadybirdButton.h>
#include <UI/Qt/PermissionPromptPopover.h>
#include <UI/Qt/Popover.h>
#include <UI/Qt/RemoteDownloads.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/SystemPrompt.h>
#include <UI/Qt/Tab.h>
#include <UI/Qt/WebContentView.h>

#include <QAction>
#include <QCheckBox>
#include <QColorDialog>
#include <QDialog>
#include <QDialogButtonBox>
#include <QDir>
#include <QEventLoop>
#include <QFileDialog>
#include <QFileInfo>
#include <QKeyEvent>
#include <QKeySequence>
#include <QLabel>
#include <QLineEdit>
#include <QListView>
#include <QMenu>
#include <QMenuBar>
#include <QMessageBox>
#include <QMouseEvent>
#include <QMoveEvent>
#include <QPointer>
#include <QPushButton>
#include <QResizeEvent>
#include <QScreen>
#include <QScrollArea>
#include <QScrollBar>
#include <QShortcut>
#include <QStyle>
#include <QTimer>
#include <QToolButton>
#include <QtCore/qtestsupport_core.h>
#include <QtWidgets/qtestsupport_widgets.h>

using namespace Ladybird;

#if defined(AK_OS_MACOS)
void qt_set_sequence_auto_mnemonic(bool);
#endif

ErrorOr<int> ladybird_main(Main::Arguments arguments)
{
    auto extension_path = ak_string_from_qstring(QFileInfo(__FILE__).dir().absoluteFilePath("Extensions/slow-popup"));
    auto commands_path = ak_string_from_qstring(QFileInfo(__FILE__).dir().absoluteFilePath("Extensions/shortcuts"));
    // The first "--" is the value of an option. Only the second separates the URLs from the options.
    Array argument_strings {
        arguments.strings[0],
        "--test-mode"sv,
        "--load-extension"sv,
        extension_path.bytes_as_string_view(),
        "--load-extension"sv,
        commands_path.bytes_as_string_view(),
        "--screenshot-path"sv,
        "--"sv,
        "--"sv,
        "about:blank"sv,
    };
    return Test::run_browser_tests(arguments, argument_strings);
}

TEST_CASE(hub_startup_options_are_not_treated_as_urls_after_double_dash)
{
    auto const& urls = Application::browser_options().raw_urls;
    EXPECT_EQ(urls.size(), 1u);
    if (!urls.is_empty())
        EXPECT_EQ(urls.first(), "about:blank"sv);
}

TEST_CASE(hub_launch_skips_required_option_values)
{
    auto launch = Hub::LaunchArguments::inspect(Array { "--profile"sv, "--"sv, "--headless=text"sv, "about:blank"sv });
    EXPECT(launch.headless);
    EXPECT_EQ(launch.options_end, 4u);

    launch = Hub::LaunchArguments::inspect(Array { "--headless=text"sv, "--profile"sv, "--"sv, "--ui-pid=123"sv, "--"sv, "--ui-pid=456"sv });
    EXPECT(launch.headless);
    EXPECT_EQ(launch.options_end, 4u);
    EXPECT_EQ(launch.ui_process_id.value_or(0), 123);

    launch = Hub::LaunchArguments::inspect(Array { "--load-extension"sv, "--headless"sv, "-C"sv, "--ui-pid=123"sv, "--"sv, "--headless=text"sv });
    EXPECT(!launch.headless);
    EXPECT_EQ(launch.options_end, 4u);
    EXPECT(!launch.ui_process_id.has_value());
}

TEST_CASE(only_a_positive_pid_from_the_last_ui_option_starts_a_watcher)
{
    auto launch = Hub::LaunchArguments::inspect(Array { "--ui-pid=123"sv, "--ui-info=ff"sv, "--ui-pid"sv, "456"sv });
    EXPECT_EQ(launch.ui_process_id.value_or(0), 456);
    for (auto invalid : { "--ui-pid=-1"sv, "--ui-pid=0"sv, "--ui-pid=2147483648"sv, "--ui-pid="sv, "--ui-pid=1foo"sv }) {
        launch = Hub::LaunchArguments::inspect(Array { "--ui-pid=123"sv, invalid });
        EXPECT(!launch.ui_process_id.has_value());
    }
}

TEST_CASE(second_launch_window_selection)
{
    using WebView::BrowserProcess;
    using WebView::NewWindow;

    Vector<ByteString> urls;
    EXPECT_EQ(BrowserProcess::window_for_handover(urls, NewWindow::No), NewWindow::Yes);
    EXPECT_EQ(BrowserProcess::window_for_handover(urls, NewWindow::Yes), NewWindow::Yes);
    EXPECT_EQ(BrowserProcess::window_for_handover(urls, NewWindow::Private), NewWindow::Private);

    urls.append("about:blank");
    EXPECT_EQ(BrowserProcess::window_for_handover(urls, NewWindow::No), NewWindow::No);
    urls.append("about:version");
    EXPECT_EQ(BrowserProcess::window_for_handover(urls, NewWindow::No), NewWindow::No);
    EXPECT_EQ(BrowserProcess::window_for_handover(urls, NewWindow::Yes), NewWindow::Yes);
    EXPECT_EQ(BrowserProcess::window_for_handover(urls, NewWindow::Private), NewWindow::Private);
}

#if defined(AK_OS_MACOS)
TEST_CASE(second_launch_from_dock)
{
    auto& application = Application::the();
    Vector<QPointer<QWidget>> other_windows;
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (is<BrowserWindow>(*widget) && widget->isVisible()) {
            widget->hide();
            other_windows.append(widget);
        }
    }

    QEvent activate(QEvent::ApplicationActivate);
    QApplication::sendEvent(qApp, &activate);
    QPointer<BrowserWindow> first = application.active_window_if_any();
    VERIFY(first);
    EXPECT(first->isVisible());
    EXPECT_EQ(first->tab_count(), 1);

    QPointer<BrowserWindow> second = &application.new_window({ URL::about_blank() });
    second->showMinimized();
    VERIFY(second->isMinimized());
    QApplication::sendEvent(qApp, &activate);
    EXPECT_EQ(application.active_window_if_any(), second.data());
    EXPECT(second->isMinimized());
    EXPECT_EQ(first->tab_count(), 1);

    first->showMinimized();
    VERIFY(first->isMinimized());
    QApplication::sendEvent(qApp, &activate);
    EXPECT_EQ(application.active_window_if_any(), second.data());
    EXPECT(first->isMinimized());
    EXPECT(!second->isMinimized());
    EXPECT_EQ(second->tab_count(), 1);
    EXPECT(QTest::qWaitFor([&] { return first->view().url() == Application::settings().new_tab_page_url(); }));

    first->deleteLater();
    second->deleteLater();
    EXPECT(QTest::qWaitFor([&] { return !first && !second; }));
    for (auto& other : other_windows) {
        if (other)
            other->show();
    }
}
#endif

TEST_CASE(new_tab_from_tab_menu_focuses_the_address_bar)
{
    auto& window = Application::the().new_window({ URL::about_blank(), URL::about_blank() });
    window.activate_tab(1);

    auto* new_tab_action = window.tab_at(0)->context_menu()->actions().first();
    new_tab_action->trigger();

    EXPECT_EQ(window.tab_count(), 3);
    EXPECT_EQ(window.current_tab(), window.tab_at(1));
    EXPECT_EQ(window.focusWidget(), &window.current_tab()->location_edit());
    EXPECT(window.current_tab()->url_is_hidden());
}

TEST_CASE(web_content_does_not_override_tab_selection_shortcuts)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    VERIFY(QTest::qWaitFor([&] { return QApplication::activeWindow() == &window; }));
    window.view().setFocus();
    VERIFY(window.view().hasFocus());

    QKeyEvent escape(QEvent::ShortcutOverride, Qt::Key_Escape, Qt::NoModifier);
    QApplication::sendEvent(&window.view(), &escape);
    EXPECT(escape.isAccepted());

    auto check_shortcuts = [&](Qt::KeyboardModifier modifier) {
        for (int key = Qt::Key_1; key <= Qt::Key_9; ++key) {
            QKeyEvent shortcut(QEvent::ShortcutOverride, key, modifier);
            QApplication::sendEvent(&window.view(), &shortcut);
            if (shortcut.isAccepted())
                FAIL(ByteString::formatted("Web content overrode {}", QKeySequence(shortcut.keyCombination()).toString()));
        }
    };
    check_shortcuts(Qt::ControlModifier);
#if !defined(AK_OS_MACOS) && !defined(AK_OS_WINDOWS)
    check_shortcuts(Qt::AltModifier);
#endif
}

static void press_key_in_focused_widget(Qt::Key key)
{
    QKeyEvent press(QEvent::KeyPress, key, Qt::NoModifier);
    auto* focus = QApplication::focusWidget();
    VERIFY(focus);
    QApplication::sendEvent(focus, &press);
}

TEST_CASE(escape_dismisses_javascript_dialogs_and_returns_to_the_page)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto& view = window.view();
    view.load_html(R"~~~(
        <script>
            const confirmed = confirm("Continue?");
            const answer = prompt("Name?", "default");
            document.title = confirmed + ":" + answer;
            addEventListener("keydown", event => document.title = event.key);
        </script>
    )~~~"sv);

    auto* buttons = view.findChild<QDialogButtonBox*>("LadybirdJavaScriptDialogButtons");
    auto* prompt = view.findChild<QLineEdit*>("LadybirdJavaScriptDialogPrompt");
    VERIFY(buttons && prompt);
    VERIFY(QTest::qWaitFor([&] { return buttons->isVisible(); }));
    EXPECT_EQ(QApplication::focusWidget(), buttons->button(QDialogButtonBox::Ok));
    press_key_in_focused_widget(Qt::Key_Escape);
    if (!QTest::qWaitFor([&] { return prompt->hasFocus(); })) {
        FAIL("Expected the prompt after pressing Escape in the confirmation dialog");
        return;
    }

    press_key_in_focused_widget(Qt::Key_Escape);
    EXPECT(QTest::qWaitFor([&] { return view.title() == "false:null"_utf16 && !view.is_loading(); }));

    view.setFocus();
    EXPECT(view.hasFocus());
    press_key_in_focused_widget(Qt::Key_Escape);
    EXPECT(QTest::qWaitFor([&] { return view.title() == "Escape"_utf16; }));
}

TEST_CASE(return_clicks_reload_on_the_crash_screen)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    VERIFY(QTest::qWaitFor([&] { return QApplication::activeWindow() == &window; }));
    window.view().on_crash_overlay_state_change(true);
    auto* reload = qobject_cast<QPushButton*>(QApplication::focusWidget());
    VERIFY(reload && window.view().isAncestorOf(reload));
    EXPECT(reload->text() == "Reload");
    bool clicked = false;
    auto connection = QObject::connect(reload, &QPushButton::clicked, [&] { clicked = true; });
    press_key_in_focused_widget(Qt::Key_Return);
    QObject::disconnect(connection);
    EXPECT(clicked);
}

TEST_CASE(extension_shortcuts_yield_to_browser_actions_and_shortcuts)
{
    HubConnection::the().async_ui_did_start();
    VERIFY(QTest::qWaitFor([] { return !HubConnection::the().extension_shortcuts(false).is_empty(); }));
    auto const& keys = HubConnection::the().extension_shortcuts(false);
    EXPECT_EQ(keys.size(), 4u);
    EXPECT(keys.contains_slow("Alt+Shift+P"sv));
    EXPECT(keys.contains_slow("Alt+Shift+S"sv));
    EXPECT(keys.contains_slow("Alt+Shift+U"sv));
    EXPECT(keys.contains_slow("Alt+Shift+Z"sv));

    BrowserWindow window({ URL::about_blank() });
    auto count = [&](QKeySequence const& key) {
        int matches = 0;
        for (auto* shortcut : window.findChildren<QShortcut*>()) {
            if (shortcut->keys().contains(key))
                ++matches;
        }
        return matches;
    };
    QKeySequence first(Qt::ALT | Qt::SHIFT | Qt::Key_P);
    QKeySequence second(Qt::ALT | Qt::SHIFT | Qt::Key_S);
    QKeySequence third(Qt::ALT | Qt::SHIFT | Qt::Key_Z);
    EXPECT_EQ(count(first), 1);
    EXPECT_EQ(count(second), 1);
    QAction action(&window);
    action.setShortcuts({ QKeySequence(Qt::Key_F2), first });
    window.addAction(&action);
    QShortcut shortcut(second, &window);
    window.update_extension_shortcuts();
    EXPECT_EQ(count(first), 0);
    EXPECT_EQ(count(second), 1);
    EXPECT_EQ(count(third), 1);
}

TEST_CASE(deleting_several_bookmarks_asks_in_the_page)
{
    auto& store = Application::bookmark_store();
    Vector<String> default_bookmarks;
    for (auto const& item : store.root_items())
        default_bookmarks.append(item.id);
    store.remove_items(default_bookmarks);
    store.add_bookmark(URL::about_blank(), "Blank"_string, {});
    store.add_folder("Folder"_string);

    auto& window = Application::the().new_window({ URL::about_bookmarks() });
    VERIFY(QTest::qWaitFor([&] { return QApplication::activeWindow() == &window; }));
    auto& view = window.view();
    VERIFY(QTest::qWaitFor([&] { return view.title() == "Bookmarks"_utf16 && !view.is_loading(); }));
    view.setFocus();

    // Showing the menu runs an event loop of its own, so a timer has to choose from it.
    bool chose_delete = false;
    QTimer menu_timer;
    QObject::connect(&menu_timer, &QTimer::timeout, [&] {
        auto* menu = qobject_cast<QMenu*>(QApplication::activePopupWidget());
        if (!menu)
            return;
        auto actions = menu->actions();
        menu->close();
        if (actions.first()->text() != "Open All in Tabs (1)")
            return;
        EXPECT(actions.last()->text() == "Delete");
        chose_delete = true;
        actions.last()->trigger();
    });
    menu_timer.start(10);

    // The page has nothing to select until it is sent the bookmarks, which can be after it has loaded.
    for (int attempt = 0; attempt < 10 && !chose_delete; ++attempt) {
        QKeyEvent select_all(QEvent::KeyPress, Qt::Key_A, Qt::ControlModifier, "a");
        QApplication::sendEvent(&view, &select_all);

        QPointF first_row { 400, 90 };
        QMouseEvent press(QEvent::MouseButtonPress, first_row, view.mapToGlobal(first_row), Qt::RightButton, Qt::RightButton, Qt::NoModifier);
        QApplication::sendEvent(&view, &press);
        QMouseEvent release(QEvent::MouseButtonRelease, first_row, view.mapToGlobal(first_row), Qt::RightButton, Qt::NoButton, Qt::NoModifier);
        QApplication::sendEvent(&view, &release);
        (void)QTest::qWaitFor([&] { return chose_delete; }, 1000);
    }
    VERIFY(chose_delete);

    auto* buttons = view.findChild<QDialogButtonBox*>("LadybirdJavaScriptDialogButtons");
    auto* message = view.findChild<QLabel*>("LadybirdJavaScriptDialogMessage");
    VERIFY(buttons && message);
    VERIFY(QTest::qWaitFor([&] { return buttons->isVisible(); }));
    EXPECT(message->text() == "Delete 2 items? Deleting a folder also deletes everything in it.");

    // With no window manager, the window does not become active again by itself once the menu has closed.
    window.activateWindow();
    VERIFY(QTest::qWaitFor([&] { return QApplication::focusWidget() == buttons->button(QDialogButtonBox::Ok); }));
    press_key_in_focused_widget(Qt::Key_Escape);
    VERIFY(QTest::qWaitFor([&] { return !buttons->isVisible() && view.hasFocus(); }));

    // The page only learns that the user cancelled after the dialog has closed, but has done so once it asks again.
    press_key_in_focused_widget(Qt::Key_Delete);
    VERIFY(QTest::qWaitFor([&] { return buttons->isVisible(); }));
    EXPECT_EQ(store.root_items().size(), 2u);
    buttons->button(QDialogButtonBox::Ok)->click();
    EXPECT(QTest::qWaitFor([&] { return store.root_items().is_empty(); }));
}

TEST_CASE(menu_for_several_bookmarks_also_opens_the_ones_in_folders)
{
    auto& store = Application::bookmark_store();
    auto folder = store.add_folder("Folder"_string);
    auto nested_folder = store.add_folder("Nested folder"_string, folder);
    auto empty_folder = store.add_folder("Empty folder"_string);
    store.add_bookmark(URL::about_blank(), "In the folder"_string, {}, folder);
    store.add_bookmark(URL::about_blank(), "In the nested folder"_string, {}, nested_folder);
    auto bookmark_in_folder = store.find_item_by_id(folder)->folder().children.last().id;

    QWidget parent;
    auto first_action = [&](std::initializer_list<String> ids) {
        auto& menu = Application::bookmarks().create_context_menu_for_items(parent, Vector<String> { ids }, [] { }, [] { });
        return menu.actions().first();
    };
    EXPECT(first_action({ folder, empty_folder })->text() == "Open All in Tabs (1)");
    EXPECT(first_action({ folder, bookmark_in_folder })->text() == "Open All in Tabs (1)");
    EXPECT(first_action({ empty_folder, nested_folder })->text() == "Open All in Tabs (1)");
    EXPECT(!first_action({ empty_folder })->text().startsWith("Open"));

    // A bookmark that is deleted while the menu is open does not open anymore.
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto* open_all = first_action({ folder, nested_folder });
    EXPECT(open_all->text() == "Open All in Tabs (2)");
    store.remove_item(nested_folder);
    open_all->trigger();
    EXPECT_EQ(window.tab_count(), 2);

    store.remove_items(Array { folder, empty_folder });
}

TEST_CASE(middle_click_opens_a_bookmark_in_the_clicked_window)
{
    Application::settings().set_appearance({ .show_bookmarks_bar = WebView::ShowBookmarksBar::Always });
    Application::bookmark_store().add_bookmark(URL::about_blank(), "Example"_string, {});

    auto& window = Application::the().new_window({ URL::about_blank() });
    auto& other_window = Application::the().new_window({ URL::about_blank() });
    VERIFY(Application::the().active_window_if_any() == &other_window);

    auto& bar = window.bookmarks_bar();
    auto* button = bar.widgetForAction(bar.actions().last());
    VERIFY(button);

    auto center = button->rect().center();
    QMouseEvent press(QEvent::MouseButtonPress, center, button->mapToGlobal(center), Qt::MiddleButton, Qt::MiddleButton, Qt::NoModifier);
    QApplication::sendEvent(button, &press);
    EXPECT(QTest::qWaitFor([&] { return window.tab_count() + other_window.tab_count() == 3; }));
    EXPECT_EQ(window.tab_count(), 2);
    EXPECT_EQ(other_window.tab_count(), 1);
}

static QPointer<MessagePopover> show_popover(BrowserWindow& window)
{
    QPointer popover = new MessagePopover(&window, 400, "Title", "Body", {}, { "Accept", {} });
    popover->show();
    return popover;
}

// Qt activates the window of a popup once the popup closes, so a popup has to be gone before another window is
// activated, or its window would come back in front of that one.
TEST_CASE(new_window_closes_the_popups_of_other_windows)
{
    auto& window = Application::the().new_window({ URL::about_blank() });

    auto open_popover = show_popover(window);
    EXPECT_EQ(QApplication::activePopupWidget(), open_popover.data());
    Application::the().new_window({ URL::about_blank() });
    EXPECT(!open_popover->isVisible());
    EXPECT_EQ(QApplication::activePopupWidget(), nullptr);

    auto closing_popover = show_popover(window);
    closing_popover->close();
    Application::the().new_window({ URL::about_blank() });
    EXPECT(!closing_popover->isVisible());
    EXPECT_EQ(QApplication::activePopupWidget(), nullptr);

    QMenu menu(&window);
    menu.addAction("Item");
    menu.popup({});
    EXPECT_EQ(QApplication::activePopupWidget(), &menu);
    Application::the().new_window({ URL::about_blank() });
    EXPECT(!menu.isVisible());
    EXPECT_EQ(QApplication::activePopupWidget(), nullptr);
}

TEST_CASE(window_brought_to_front_closes_only_the_popups_of_other_windows)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto& other_window = Application::the().new_window({ URL::about_blank() });

    auto popover = show_popover(window);
    window.bring_to_front();
    EXPECT(popover->isVisible());
    other_window.bring_to_front();
    EXPECT(!popover->isVisible());
}

TEST_CASE(passkey_prompt_waits_for_its_window_while_another_window_is_in_front)
{
    auto& other_window = Application::the().new_window({ URL::about_blank() });
    auto& window = Application::the().new_window({ URL::about_blank() });
    VERIFY(QTest::qWaitFor([&] { return QApplication::activeWindow() == &window; }));

    auto is_answered = false;
    window.view().on_request_passkey_choice(WebView::PasskeyChoiceKind::Account, "example.com"_string, { "Passkey"_utf16 }, [&](auto) { is_answered = true; });
    QPointer prompt = QApplication::activePopupWidget();
    VERIFY(prompt);

    close_popups_of_other_windows(other_window);
    EXPECT(!prompt->isVisible());
    QTest::qWait(50);
    EXPECT(!is_answered);
    window.view().on_dismiss_passkey_prompt();
}

TEST_CASE(permission_prompt_waits_for_its_window_while_another_window_is_in_front)
{
    auto& other_window = Application::the().new_window({ URL::about_blank() });
    auto& window = Application::the().new_window({ URL::about_blank() });
    VERIFY(QTest::qWaitFor([&] { return QApplication::activeWindow() == &window; }));

    WebView::PermissionPromptRequest request { Web::Permissions::PermissionName::Geolocation, URL::about_blank().origin() };
    auto is_answered = false;
    window.view().on_request_permission(request, [&](auto) { is_answered = true; });
    QPointer prompt = QApplication::activePopupWidget();
    VERIFY(prompt);

    // A window manager can take a while to activate the other window, and the prompt must not be dismissed until then.
    close_popups_of_other_windows(other_window);
    EXPECT(!prompt->isVisible());
    QTest::qWait(50);
    EXPECT(!is_answered);

    other_window.bring_to_front();
    EXPECT(QTest::qWaitFor([&] { return QApplication::activeWindow() == &other_window; }));
    QTest::qWait(50);
    EXPECT(!is_answered);
    window.view().on_cancel_permission_prompt(request);
}

static Optional<String> do_window_request(WebView::WindowRequest const& request, Optional<u64>* new_window_key = nullptr)
{
    Optional<String> error;
    auto is_done = false;
    Application::the().do_window_request(request, [&](Optional<String> request_error, Optional<u64> window_key) {
        error = move(request_error);
        if (new_window_key)
            *new_window_key = window_key;
        is_done = true;
    });
    VERIFY(QTest::qWaitFor([&] { return is_done; }));
    return error;
}

static WebView::WindowRequest request_for_popup_window(StringView url)
{
    WebView::WindowRequest request;
    request.kind = WebView::WindowRequest::Kind::OpenWindow;
    request.urls.append(URL::Parser::basic_parse(url).release_value());
    request.extension_name = "Extension"_string;
    request.is_popup = true;
    return request;
}

static HubWindow* open_popup_window(WebView::WindowRequest const& request)
{
    Optional<u64> key;
    EXPECT(!do_window_request(request, &key).has_value());
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (auto* window = as_if<HubWindow>(widget); window && window->hub_window_key() == key)
            return window;
    }
    return nullptr;
}

class UpdateOfferObserver final : public QObject {
public:
    UpdateOfferObserver()
    {
        qApp->installEventFilter(this);
    }

    bool application_active { false };
    QPointer<QWidget> alerted;
    QPointer<QWidget> raised;

private:
    TemporaryChange<Function<bool()>> m_active { Application::the().is_active, [this] { return application_active; } };
    TemporaryChange<Function<void(QWidget&)>> m_alert { Application::the().alert, [this](QWidget& window) { alerted = &window; } };

    virtual bool eventFilter(QObject* object, QEvent* event) override
    {
        auto* widget = qobject_cast<QWidget*>(object);
        if (event->type() == QEvent::ZOrderChange && widget && widget->isWindow())
            raised = widget;
        return false;
    }
};

TEST_CASE(background_focus_update_offers)
{
    auto& application = Application::the();
    QPointer window = &application.new_window({});
    VERIFY(QTest::qWaitFor([&] { return window->isActiveWindow(); }));
    auto check_offer = [&](auto offer) {
        UpdateOfferObserver observer;
        offer();
        EXPECT(application.update_button_label().has_value());
        EXPECT(!QApplication::activePopupWidget());
        EXPECT(!observer.raised);
        EXPECT(observer.alerted == window);
        observer.alerted = nullptr;
        observer.application_active = true;
        offer();
        auto* popup = as_if<MessagePopover>(QApplication::activePopupWidget());
        VERIFY(popup);
        EXPECT(popup->isVisible());
        EXPECT(observer.raised == popup);
        EXPECT(!observer.alerted);
        popup->close_immediately();
        VERIFY(QTest::qWaitFor([&] { return window->isActiveWindow(); }));
    };
#if defined(LADYBIRD_HAS_UPDATE_CHECK)
    check_offer([] {
        HubClientStub& ui = HubConnection::the();
        ui.app_display_update_check_result(WebView::UpdateCheckResult::Kind::UpdateAvailable, "1.2.3"_string, {}, WebView::InstallMethod::Source, WebView::UpdateCheckTrigger::Automatic);
    });
#endif
    check_offer([&] { application.offer_restart_after_update(WebView::UpdateCheckTrigger::Automatic); });
    window->close();
    VERIFY(QTest::qWaitFor([&] { return !window; }));
}

TEST_CASE(unsigned_extension_install_requires_opt_in_and_confirmation)
{
    auto& settings = Application::settings();
    constexpr auto allow_unsigned = WebView::ConfigVariableID::AllowUnsignedExtensions;
    EXPECT(!settings.config_variable_as_bool(allow_unsigned));

    auto path = QFileInfo(__FILE__).dir().absoluteFilePath("../../LibWeb/Extensions/packed.xpi");
    VERIFY(QFileInfo::exists(path));
    auto ask_to_install = [&] {
        HubConnection::the().async_install_extension_from_file(ak_byte_string_from_qstring(path));
        VERIFY(QTest::qWaitFor([] { return QApplication::activeModalWidget(); }));
        return QPointer<QDialog>(qobject_cast<QDialog*>(QApplication::activeModalWidget()));
    };

    auto notice = ask_to_install();
    VERIFY(notice);
    auto* message = notice->findChild<QLabel*>("LadybirdExtensionDialogText");
    VERIFY(message);
    EXPECT(message->text().contains("Allow unsigned extensions"));
    auto* dismiss_notice = notice->findChild<QPushButton*>("LadybirdExtensionDialogDismissButton");
    VERIFY(dismiss_notice);
    dismiss_notice->click();
    VERIFY(QTest::qWaitFor([&] { return !notice; }));

    settings.set_config_variable(allow_unsigned, true);
    auto prompt = ask_to_install();
    VERIFY(prompt);
    auto* confirmation = prompt->findChild<QCheckBox*>();
    auto* cancel = prompt->findChild<QPushButton*>("LadybirdExtensionDialogDismissButton");
    auto* accept = prompt->findChild<QPushButton*>("LadybirdExtensionDialogAcceptButton");
    VERIFY(confirmation && cancel && accept);
    EXPECT(cancel->isDefault());
    EXPECT(!confirmation->isChecked());
    EXPECT(!accept->isEnabled());
    confirmation->click();
    EXPECT(accept->isEnabled());
    EXPECT(cancel->isDefault());
    // Enter only presses the accept button while that has the focus.
    accept->setFocus();
    EXPECT(QTest::qWaitFor([&] { return accept->isDefault() && !cancel->isDefault(); }));
    confirmation->setFocus();
    EXPECT(QTest::qWaitFor([&] { return cancel->isDefault() && !accept->isDefault(); }));
    confirmation->click();
    EXPECT(!accept->isEnabled());
    prompt->reject();
    VERIFY(QTest::qWaitFor([&] { return !prompt; }));
    settings.set_config_variable(allow_unsigned, false);
}

TEST_CASE(extension_install_prompt_fits_on_a_screen_that_is_too_short_for_all_permissions)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    VERIFY(QTest::qWaitFor([&] { return QApplication::activeWindow() == &window; }));

    Hub::ExtensionInstallPrompt prompt;
    prompt.title = "Add Extension?"_string;
    prompt.version_line = "Version 1.0"_string;
    prompt.intro = "It will be able to:"_string;
    prompt.groups.append({ "Websites"_string, {} });
    for (int i = 0; i < 50; ++i)
        prompt.groups.last().lines.append(MUST(String::formatted("Read and change data on site {}", i)));
    // This is long enough that the prompt would be taller than the screen if the list did not give way.
    prompt.notice = MUST(String::repeated("This text takes up some of the height. "_string, 20));
    show_extension_install_prompt(prompt);

    VERIFY(QTest::qWaitFor([] { return QApplication::activeModalWidget(); }));
    QPointer<QWidget> dialog = QApplication::activeModalWidget();
    auto* list = dialog->findChild<QScrollArea*>("LadybirdExtensionDialogList");
    auto* accept = dialog->findChild<QPushButton*>("LadybirdExtensionDialogAcceptButton");
    VERIFY(list && accept);
    EXPECT(dialog->height() <= window.screen()->availableGeometry().height());
    EXPECT(dialog->rect().contains(QRect(accept->mapTo(dialog, QPoint {}), accept->size())));
    EXPECT(list->verticalScrollBar()->maximum() > 0);

    dialog->close();
    VERIFY(QTest::qWaitFor([&] { return !dialog; }));
}

static constexpr auto slow_popup_extension_id = "slow-popup@extensions.tests.ladybird.org"sv;

// Puts the button of the extension in the toolbar of the window, and returns it once it is there.
static QToolButton* button_of_slow_popup(BrowserWindow& window)
{
    auto find_button = [&]() -> QToolButton* {
        for (auto* button : window.findChildren<QToolButton*>()) {
            if (button->property("extensionId").toString() == qstring_from_ak_string(slow_popup_extension_id))
                return button;
        }
        return nullptr;
    };
    // The Hub tells of the buttons of extensions once the UI has started, which the main function of the browser tells it.
    HubConnection::the().async_ui_did_start();
    if (!QTest::qWaitFor([] { return !extension_actions().is_empty(); }))
        return nullptr;
    HubConnection::the().async_set_extension_pinned(MUST(String::from_utf8(slow_popup_extension_id)), true);
    if (!QTest::qWaitFor([&] { return find_button() != nullptr; }))
        return nullptr;
    return find_button();
}

static ExtensionPopover* extension_popover(BrowserWindow& window)
{
    for (auto* widget : window.findChildren<QWidget*>()) {
        if (auto* popover = as_if<ExtensionPopover>(widget))
            return popover;
    }
    return nullptr;
}

static QPointer<ExtensionPopover> open_slow_popup(BrowserWindow& window, QToolButton& button)
{
    button.click();
    VERIFY(QTest::qWaitFor([&] { return extension_popover(window) != nullptr; }));
    return extension_popover(window);
}

TEST_CASE(extension_popup_is_shown_once_its_page_has_content_at_its_final_size)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto* button = button_of_slow_popup(window);
    VERIFY(button);

    auto popover = open_slow_popup(window, *button);
    EXPECT(popover->is_open());
    EXPECT(!popover->isVisible());
    EXPECT(button->isChecked());

    Vector<QSize> sizes;
    popover->on_size_change = [&] {
        if (popover->isVisible())
            sizes.append(popover->card().size());
    };
    VERIFY(QTest::qWaitFor([&] { return popover->isVisible(); }));
    EXPECT(button->isChecked());
    auto* view = popover->findChild<WebContentView*>();
    VERIFY(view);
    EXPECT_EQ(view->size(), QSize(240, 100));
#ifndef LADYBIRD_QT_USE_IOSURFACE_LAYER
    // The page was painted before the popover was shown, so its first frame has the content. Qt does not paint the page
    // of a view that shows it in a layer of its own.
    EXPECT_EQ(view->grab().toImage().pixelColor(200, 80), QColor(Qt::green));
#endif
    QTest::qWait(100);
    EXPECT(sizes.is_empty());

    popover->dismiss();
    EXPECT(QTest::qWaitFor([&] { return !popover; }));
    EXPECT(!button->isChecked());
}

TEST_CASE(extension_popup_waits_for_a_frame_at_the_latest_size)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto* button = button_of_slow_popup(window);
    VERIFY(button);
    auto popover = open_slow_popup(window, *button);
    auto* view = popover->findChild<WebContentView*>();
    VERIFY(view);

    HubClientStub& hub = HubConnection::the();
    popover->on_size_change = [&] {
        if (view->size() != QSize(240, 100))
            return;
        hub.extension_popup_show(popover->view_id());
        EXPECT(!popover->isVisible());
        hub.extension_popup_resize(popover->view_id(), { 250, 110 });
    };

    QEventLoop loop;
    popover->on_visibility_change = [&](bool visible) {
        if (!visible)
            return;
        EXPECT_EQ(view->size(), QSize(250, 110));
        auto frame = view->backing_stores().displayed_frame();
        EXPECT(frame.has_value());
        if (frame.has_value()) {
            auto scale = view->device_pixel_ratio();
            EXPECT_EQ(frame->size, Gfx::IntSize(static_cast<int>(250 * scale), static_cast<int>(110 * scale)));
        }
        loop.quit();
    };
    bool timed_out = false;
    QTimer::singleShot(10'000, &loop, [&] {
        timed_out = true;
        loop.quit();
    });
    loop.exec();
    EXPECT(!timed_out);
    popover->dismiss();
    EXPECT(QTest::qWaitFor([&] { return !popover; }));
}

// QApplication::sendEvent() marks an event as one that did not come from the system, which input from the user does.
// QEvent lets this class, which QtTest uses for the same, mark an event as such.
class QSpontaneKeyEvent {
public:
    static void set_spontaneous(QEvent& event) { event.setSpontaneous(); }
};

static void send_input_from_user(QWidget& widget, QEvent& event)
{
    QSpontaneKeyEvent::set_spontaneous(event);
    QApplication::instance()->notify(&widget, &event);
}

static void send_mouse_event(QWidget& widget, QEvent::Type type, Qt::MouseButtons buttons)
{
    auto position = widget.rect().center();
    QMouseEvent event(type, position, widget.mapToGlobal(position), Qt::LeftButton, buttons, Qt::NoModifier);
    send_input_from_user(widget, event);
}

static void send_key_event(QWidget& widget, QEvent::Type type, Qt::Key key, Qt::KeyboardModifiers modifiers = Qt::NoModifier, QString const& text = {})
{
    QKeyEvent event(type, key, modifiers, text);
    send_input_from_user(widget, event);
}

<<<<<<< HEAD
=======
static constexpr auto page_that_measures_its_viewport = R"HTML(
    <!doctype html>
    <script>
        const size = () => innerWidth + "x" + innerHeight;
        const initial = size();
        addEventListener("load", () => {
            document.title = [document.visibilityState, initial, size()].join(" ");
            let resizes = 0;
            addEventListener("resize", () => ++resizes);
            document.addEventListener("visibilitychange", () => {
                if (document.hidden)
                    return;
                requestAnimationFrame(() => requestAnimationFrame(() => {
                    document.title = "shown " + size() + " " + resizes;
                }));
            });
        });
    </script>
)HTML"sv;

static void check_background_viewport(BrowserWindow& window, int index)
{
    auto& tab = *window.tab_at(index);
    auto title = [&] { return qstring_from_utf16_string(tab.view().title()); };
    VERIFY(QTest::qWaitFor([&] { return tab.is_loaded() && title().startsWith("hidden "); }));
    auto hidden = title().split(' ');
    VERIFY(hidden.size() == 3);
    window.activate_tab(index);
    VERIFY(QTest::qWaitFor([&] { return title().startsWith("shown "); }));
    auto shown = title().split(' ');
    VERIFY(shown.size() == 3);
    EXPECT_EQ(shown[1], QString("%1x%2").arg(tab.view().width()).arg(tab.view().height()));
    EXPECT_EQ(hidden[1], shown[1]);
    EXPECT_EQ(hidden[2], shown[1]);
    EXPECT_EQ(shown[2], QStringLiteral("0"));
}

static URL::URL viewport_page_url()
{
    return URL::create_with_data("text/html"sv, page_that_measures_its_viewport);
}

TEST_CASE(background_viewport_of_middle_clicked_link)
{
    Test::PageServer server([](StringView path) {
        if (path == "/"sv)
            return Test::PageResponse { .body = R"(<a style="position:fixed;inset:0" href="/child">Link</a><title>Ready</title>)"sv };
        return Test::PageResponse { .body = page_that_measures_its_viewport };
    });
    auto& window = Application::the().new_window({ server.url("127.0.0.1"sv, "/"sv) });
    auto cleanup = delete_after_test(window);
    auto& view = window.view();
    VERIFY(QTest::qWaitFor([&] { return view.title() == "Ready"_utf16 && !view.is_loading(); }));
    auto position = view.rect().center();
    QMouseEvent press(QEvent::MouseButtonPress, position, view.mapToGlobal(position), Qt::MiddleButton, Qt::MiddleButton, Qt::NoModifier);
    QMouseEvent release(QEvent::MouseButtonRelease, position, view.mapToGlobal(position), Qt::MiddleButton, Qt::NoButton, Qt::NoModifier);
    send_input_from_user(view, press);
    send_input_from_user(view, release);
    VERIFY(QTest::qWaitFor([&] { return window.tab_count() == 2; }));
    check_background_viewport(window, 1);
}

TEST_CASE(background_viewport_after_resizing_while_queued)
{
    size_t held = 0;
    Test::PageServer server([&](StringView path) {
        if (path == "/last"sv)
            return Test::PageResponse { .body = page_that_measures_its_viewport };
        ++held;
        return Test::PageResponse { .body = "<title>Ready</title>"sv, .hold = true };
    });
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto cleanup = delete_after_test(window);
    auto& store = Application::bookmark_store();
    auto folder = store.add_folder("Links"_string).release_value();
    ScopeGuard remove_folder = [&] { store.remove_item(folder); };
    for (auto path : { "/one"sv, "/two"sv, "/three"sv, "/four"sv, "/last"sv })
        store.add_bookmark(server.url("127.0.0.1"sv, path), {}, {}, folder);
    auto& menu = Application::bookmarks().create_context_menu_for_items(window, Array { folder }, [] { }, [] { });
    menu.actions().first()->trigger();
    VERIFY(window.tab_count() == 6);
    VERIFY(QTest::qWaitFor([&] { return held == 4; }));
    EXPECT(!window.tab_at(5)->is_loaded());
    auto first_size = window.tab_at(1)->view().size();
    auto old_size = window.view().size();
    window.resize(window.size() + QSize(120, 80));
    VERIFY(QTest::qWaitFor([&] { return window.view().size() != old_size; }));
    server.send_held_responses();
    check_background_viewport(window, 5);
    EXPECT_EQ(window.tab_at(1)->view().size(), first_size);
}

TEST_CASE(background_viewport_of_restored_pinned_tab)
{
    auto& window = Application::the().new_window({}, {}, BrowserWindow::IsPopupWindow::No, WebView::IsPrivate::No, {}, ShowWindow::No);
    auto cleanup = delete_after_test(window);
    window.restore_tabs({ { .tab_id = -1, .url = viewport_page_url(), .pinned = true }, { .tab_id = -2, .url = URL::about_blank() } }, 1);
    VERIFY(QTest::qWaitFor([&] { return qstring_from_utf16_string(window.tab_at(0)->view().title()).startsWith("hidden "); }));
    window.show();
    check_background_viewport(window, 0);
}

TEST_CASE(background_viewport_with_bookmarks_only_on_the_new_tab_page)
{
    auto& settings = Application::settings();
    auto appearance = settings.appearance();
    ScopeGuard restore = [&] { settings.set_appearance(appearance); };
    settings.set_appearance({ .show_bookmarks_bar = WebView::ShowBookmarksBar::OnNewTabPage });
    auto& window = Application::the().new_window({ settings.new_tab_page_url() });
    auto cleanup = delete_after_test(window);
    VERIFY(QTest::qWaitFor([&] { return window.bookmarks_bar().isVisible(); }));
    auto height = window.view().height();
    window.new_tab_from_url(viewport_page_url(), Web::HTML::ActivateTab::No, BrowserWindow::TabLocation::end());
    EXPECT_EQ(window.view().height(), height);
    check_background_viewport(window, 1);
    EXPECT(!window.bookmarks_bar().isVisible());
    EXPECT(window.view().height() > height);
}

TEST_CASE(background_viewport_of_another_new_tab_page)
{
    auto& settings = Application::settings();
    auto appearance = settings.appearance();
    ScopeGuard restore = [&] { settings.set_appearance(appearance); };
    settings.set_appearance({ .show_bookmarks_bar = WebView::ShowBookmarksBar::OnNewTabPage });
    for (bool fullscreen : { false, true }) {
        Vector<URL::URL> urls { settings.new_tab_page_url() };
        if (!fullscreen)
            urls.append(settings.new_tab_page_url());
        auto& window = Application::the().new_window(urls);
        auto cleanup = delete_after_test(window);
        if (fullscreen)
            window.showFullScreen();
        VERIFY(QTest::qWaitFor([&] { return window.isFullScreen() == fullscreen && window.bookmarks_bar().isVisible() && !window.view().is_loading(); }));
        window.duplicate_tab(*window.current_tab(), Web::HTML::ActivateTab::No);
        window.new_tab_from_url(settings.new_tab_page_url(), Web::HTML::ActivateTab::No, BrowserWindow::TabLocation::end());
        EXPECT_EQ(window.tab_count(), fullscreen ? 3 : 4);
        window.for_each_tab([&](Tab& tab) { EXPECT_EQ(tab.view().size(), window.view().size()); });
    }
}

TEST_CASE(background_viewport_of_restored_pinned_new_tab_page)
{
    auto& settings = Application::settings();
    auto appearance = settings.appearance();
    ScopeGuard restore = [&] { settings.set_appearance(appearance); };
    settings.set_appearance({ .show_bookmarks_bar = WebView::ShowBookmarksBar::OnNewTabPage });
    auto url = settings.new_tab_page_url();
    auto& window = Application::the().new_window({}, {}, BrowserWindow::IsPopupWindow::No, WebView::IsPrivate::No, {}, ShowWindow::No);
    auto cleanup = delete_after_test(window);
    window.restore_tabs({ { .tab_id = -1, .url = url, .pinned = true }, { .tab_id = -2, .url = url } }, 1);
    window.show();
    VERIFY(QTest::qWaitFor([&] { return window.bookmarks_bar().isVisible() && !window.view().is_loading(); }));
    EXPECT_EQ(window.tab_at(0)->view().size(), window.view().size());
}

TEST_CASE(background_viewport_with_extension_side_panel)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto cleanup = delete_after_test(window);
    window.resize(1100, 720);
    auto width = window.view().width();
    auto& panel = window.open_extension_side_panel({}, "example"_string);
    VERIFY(QTest::qWaitFor([&] { return window.view().width() == width - panel.width(); }));
    Application::background_tab_loader().enqueue(window.create_deferred_tab(viewport_page_url(), BrowserWindow::TabLocation::end()));
    check_background_viewport(window, 1);
    window.close_extension_side_panel(panel);
}

TEST_CASE(background_viewport_with_vertical_tabs)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto cleanup = delete_after_test(window);
    auto& tabs = window.tab_widget();
    tabs.set_vertical_tabs_enabled(true);
    for (bool expanded : { false, true }) {
        tabs.set_vertical_tabs_expanded(expanded);
        Application::background_tab_loader().enqueue(window.create_deferred_tab(viewport_page_url(), BrowserWindow::TabLocation::end()));
        VERIFY(QTest::qWaitFor([&] { return !tabs.vertical_tabs_are_toggling(); }));
        check_background_viewport(window, window.tab_count() - 1);
    }
}

TEST_CASE(background_viewport_in_minimized_window)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto cleanup = delete_after_test(window);
    window.showMinimized();
    auto& tab = window.create_deferred_tab(viewport_page_url(), BrowserWindow::TabLocation::end());
    Application::background_tab_loader().enqueue(tab);
    VERIFY(QTest::qWaitFor([&] { return tab.is_loaded() && qstring_from_utf16_string(tab.view().title()).startsWith("hidden "); }));
    window.showNormal();
    check_background_viewport(window, 1);
}

TEST_CASE(background_viewport_of_tab_moved_before_loading)
{
    auto& source = Application::the().new_window({ URL::about_blank() });
    auto cleanup_source = delete_after_test(source);
    auto& destination = Application::the().new_window({ URL::about_blank() });
    auto cleanup_destination = delete_after_test(destination);
    destination.resize(950, 710);
    auto& tab = source.create_deferred_tab(viewport_page_url(), BrowserWindow::TabLocation::end());
    source.move_tab_to_window(1, destination, 1, Web::HTML::ActivateTab::No);
    EXPECT_NE(source.view().size(), destination.view().size());
    Application::background_tab_loader().enqueue(tab);
    check_background_viewport(destination, 1);
}

TEST_CASE(background_viewport_of_tab_moved_after_loading)
{
    auto& source = Application::the().new_window({ URL::about_blank() });
    auto cleanup_source = delete_after_test(source);
    auto& destination = Application::the().new_window({ URL::about_blank() });
    auto cleanup_destination = delete_after_test(destination);
    destination.resize(950, 710);
    auto& tab = source.new_tab_from_url(viewport_page_url(), Web::HTML::ActivateTab::No, BrowserWindow::TabLocation::end());
    VERIFY(QTest::qWaitFor([&] { return tab.has_had_real_size() && qstring_from_utf16_string(tab.view().title()).startsWith("hidden "); }));
    auto size = tab.view().size();
    EXPECT_NE(size, destination.view().size());
    source.move_tab_to_window(1, destination, 1, Web::HTML::ActivateTab::No);
    EXPECT_EQ(tab.view().size(), size);
    auto destination_size = destination.view().size();
    destination.activate_tab(1);
    EXPECT(QTest::qWaitFor([&] { return tab.view().size() == destination_size; }));
}

TEST_CASE(background_viewport_while_another_page_is_fullscreen)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto cleanup = delete_after_test(window);
    window.resize(750, 520);
    auto size = window.view().size();
    window.fullscreen_mode().enter(window.current_tab());
    VERIFY(QTest::qWaitFor([&] { return window.isFullScreen() && window.view().size() != size; }));
    window.new_tab_from_url(viewport_page_url(), Web::HTML::ActivateTab::No, BrowserWindow::TabLocation::end());
    auto& view = window.tab_at(1)->view();
    auto measured = QString("%1x%2").arg(size.width()).arg(size.height());
    VERIFY(QTest::qWaitFor([&] { return qstring_from_utf16_string(view.title()).startsWith("hidden "); }));
    EXPECT_EQ(qstring_from_utf16_string(view.title()), QString("hidden %1 %1").arg(measured));

    window.activate_tab(1);
    EXPECT(QTest::qWaitFor([&] { return !window.isFullScreen() && view.size() == size; }));
}

TEST_CASE(javascript_dialogs_identify_a_cross_origin_frame)
{
    Test::PageServer server([](StringView path) {
        if (path == "/frame"sv)
            return Test::PageResponse { .body = R"(<script>alert("Alert"); confirm("Confirm"); prompt("Prompt");</script>)"sv };
        return Test::PageResponse { .body = R"(
            <iframe></iframe>
            <script>
                frames[0].location = "http://127.0.0.1:" + location.port + "/frame";
                onload = () => {
                    alert("Top");
                    document.querySelector("iframe").src = "data:text/html,<script>alert('Opaque')<\/script>";
                };
            </script>
        )"sv };
    });
    auto& window = Application::the().new_window({ server.url("localhost"sv, "/"sv) });
    auto& view = window.view();
    auto* title = view.findChild<QLabel*>("LadybirdJavaScriptDialogTitle");
    auto* message = view.findChild<QLabel*>("LadybirdJavaScriptDialogMessage");
    auto* buttons = view.findChild<QDialogButtonBox*>("LadybirdJavaScriptDialogButtons");
    VERIFY(title && message && buttons);
    auto origin = qstring_from_ak_string(server.url("127.0.0.1"sv, "/frame"sv).origin().serialize());
    auto check_dialog = [&](QString const& text, QString const& expected_title) {
        VERIFY(QTest::qWaitFor([&] { return buttons->isVisible() && message->text() == text; }));
        EXPECT_EQ(title->text(), expected_title);
        buttons->button(QDialogButtonBox::Ok)->click();
    };
    for (auto text : { "Alert", "Confirm", "Prompt" })
        check_dialog(text, "Frame from " + origin + " says");
    check_dialog("Top", "localhost says");
    check_dialog("Opaque", "This document says");
}

struct OpenExtensionPopup {
    QPointer<ExtensionPopover> popover;
    QToolButton* button;
};

static OpenExtensionPopup open_extension_popup(BrowserWindow& window)
{
    window.activateWindow();
    VERIFY(QTest::qWaitFor([&] { return window.isActiveWindow(); }));
    auto* button = button_of_slow_popup(window);
    VERIFY(button);
    auto popover = open_popup_from_button(window, *button);
    VERIFY(QTest::qWaitFor([&] { return popover && popover->isVisible(); }));
    return { popover, button };
}

TEST_CASE(extension_popup_dialog_fits_a_short_page)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto [popover, button] = open_extension_popup(window);
    auto* view = popover->findChild<WebContentView*>();
    VERIFY(view);
    auto* title = view->findChild<QLabel*>("LadybirdJavaScriptDialogTitle");
    auto* label = view->findChild<QLabel*>("LadybirdJavaScriptDialogMessage");
    auto* area = view->findChild<QScrollArea*>("LadybirdJavaScriptDialogMessageArea");
    auto* buttons = view->findChild<QDialogButtonBox*>("LadybirdJavaScriptDialogButtons");
    VERIFY(title && label && area && buttons);
    auto fits = [&](QWidget& widget) {
        return widget.isVisible() && !widget.size().isEmpty() && view->rect().contains(QRect(widget.mapTo(view, QPoint {}), widget.size()));
    };

    HubClientStub& ui = HubConnection::the();
    popover->set_page_size({ 100, 40 });
    auto message = QString("A question about this choice.\n").repeated(60);
    EXPECT(!MUST(ui.handle(make<Messages::HubClient::ViewRequestConfirm>(popover->view_id(), view->url().origin(), utf16_string_from_qstring(message)))));
    EXPECT(QTest::qWaitFor([&] { return area->viewport()->height() >= 3 * label->fontMetrics().lineSpacing(); }));
    popover->set_page_size({ 25, 25 });
    EXPECT(QTest::qWaitFor([&] { return fits(*title) && fits(*area) && fits(*buttons); }));
    EXPECT(label->isVisible() && label->height() > 0 && label->text() == message);
    EXPECT(area->viewport()->height() >= 3 * label->fontMetrics().lineSpacing());
    EXPECT(area->verticalScrollBar()->maximum() > 0);
    EXPECT(view->screen()->availableGeometry().contains(QRect(view->mapToGlobal(QPoint {}), view->size())));
    for (auto* choice : buttons->buttons())
        EXPECT(fits(*choice));
    buttons->button(QDialogButtonBox::Cancel)->click();
    EXPECT(view->size() == QSize(25, 25));

    EXPECT(!MUST(ui.handle(make<Messages::HubClient::ViewRequestPrompt>(popover->view_id(), view->url().origin(), "Name?"_utf16, "Default"_utf16))));
    auto* prompt = view->findChild<QLineEdit*>("LadybirdJavaScriptDialogPrompt");
    auto* block = view->findChild<QCheckBox*>("LadybirdJavaScriptDialogBlockFurtherDialogs");
    VERIFY(prompt && block);
    EXPECT(QTest::qWaitFor([&] { return fits(*title) && fits(*label) && fits(*prompt) && fits(*block) && fits(*buttons); }));
    EXPECT(label->text() == "Name?" && area->viewport()->height() >= label->fontMetrics().height());
    buttons->button(QDialogButtonBox::Ok)->click();
    EXPECT(view->size() == QSize(25, 25));
}

TEST_CASE(extension_popup_dialog_ignores_input_when_first_shown)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto [popover, button] = open_extension_popup(window);
    auto* view = popover->findChild<WebContentView*>();
    VERIFY(view);
    popover->set_page_size({ 520, 400 });
    HubClientStub& ui = HubConnection::the();
    EXPECT(!MUST(ui.handle(make<Messages::HubClient::ViewRequestConfirm>(popover->view_id(), view->url().origin(), "Continue?"_utf16))));
    auto* buttons = view->findChild<QDialogButtonBox*>("LadybirdJavaScriptDialogButtons");
    VERIFY(buttons && buttons->isVisible());
    auto* ok = buttons->button(QDialogButtonBox::Ok);
    VERIFY(ok && ok->isVisible() && !ok->size().isEmpty());
    send_mouse_event(*ok, QEvent::MouseButtonPress, Qt::LeftButton);
    send_mouse_event(*ok, QEvent::MouseButtonRelease, Qt::NoButton);
    EXPECT(buttons->isVisible());
    send_key_event(*ok, QEvent::KeyPress, Qt::Key_Return);
    EXPECT(buttons->isVisible());
}

TEST_CASE(extension_popup_dialog_during_load)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    window.activateWindow();
    VERIFY(QTest::qWaitFor([&] { return window.isActiveWindow(); }));
    auto* button = button_of_extension(window, "dialog-popup@extensions.tests.ladybird.org"sv);
    VERIFY(button);
    auto popover = open_popup_from_button(window, *button);
    QPointer view = popover->findChild<WebContentView*>();
    VERIFY(view);
    QPointer buttons = view->findChild<QDialogButtonBox*>("LadybirdJavaScriptDialogButtons");
    VERIFY(buttons);
    VERIFY(QTest::qWaitFor([&] { return buttons && buttons->button(QDialogButtonBox::Ok); }));
    EXPECT(popover && popover->isVisible() && buttons->isVisible());
    auto click_ok = [&] {
        auto* ok = buttons->button(QDialogButtonBox::Ok);
        send_mouse_event(*ok, QEvent::MouseButtonPress, Qt::LeftButton);
        send_mouse_event(*ok, QEvent::MouseButtonRelease, Qt::NoButton);
    };
    click_ok();
    EXPECT(buttons && buttons->isVisible());
    EXPECT(QTest::qWaitFor([&] {
        if (buttons && buttons->isVisible())
            click_ok();
        return view && view->title() == "Accepted"_utf16 && !view->is_loading() && view->size() == QSize(100, 40);
    }));
}

template<typename Request>
static void expect_canceled_popup_request(NonnullOwnPtr<Request> request, auto is_canceled)
{
    auto pair = TRY_OR_FAIL(IPC::Transport::create_paired());
    auto receiver = TRY_OR_FAIL(pair.remote_handle.create_transport());
    request->set_request_id(1);
    request->set_reply_poster(IPC::ThreadSafeMessagePoster::create(*pair.local));
    HubClientStub& ui = HubConnection::the();
    EXPECT(!MUST(ui.handle(AK::move(request))));
    pair.local->flush();
    receiver->wait_until_incoming_is_current();
    size_t replies = 0;
    receiver->read_as_many_messages_as_possible_without_blocking([&](auto&& message) {
        using Response = typename Request::ResponseType;
        auto reply = MUST(HubClientEndpoint::decode_message(message.bytes.bytes(), message.attachments));
        VERIFY(reply->message_id() == Response::static_message_id());
        EXPECT(is_canceled(static_cast<Response&>(*reply)));
        ++replies;
    });
    EXPECT_EQ(replies, 1u);
}

TEST_CASE(extension_popup_dialog_in_an_inactive_window_is_canceled)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto* button = button_of_slow_popup(window);
    VERIFY(button);
    auto& other = Application::the().new_window({ URL::about_blank() });
    other.activateWindow();
    VERIFY(QTest::qWaitFor([&] { return other.isActiveWindow(); }));
    auto popover = open_popup_from_button(window, *button);
    auto* view = popover->findChild<WebContentView*>();
    VERIFY(view && !window.isActiveWindow());
    VERIFY(QTest::qWaitFor([&] { return popover && view->size() == QSize(400, 300); }));
    expect_canceled_popup_request(make<Messages::HubClient::ViewRequestConfirm>(popover->view_id(), view->url().origin(), "Continue?"_utf16), [](auto& reply) { return !reply.accepted(); });
    EXPECT(!popover->is_open() && !popover->isVisible());
}

TEST_CASE(extension_popup_dialog_requests_after_dismissal_are_canceled)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto [popover, button] = open_extension_popup(window);
    auto* view = popover->findChild<WebContentView*>();
    VERIFY(view);
    auto id = popover->view_id();
    popover->dismiss();
    VERIFY(popover && !popover->is_open());

    Optional<bool> answer;
    auto url = URL::Parser::basic_parse("web+test:example"sv).release_value();
    view->on_request_external_url_confirmation(url, view->url().origin(), "Test App"_string, [&](bool accepted) { answer = accepted; });
    EXPECT(answer.has_value() && !*answer);
    EXPECT(popover->windowType() == Qt::Popup);
    expect_canceled_popup_request(make<Messages::HubClient::ViewRequestFilePicker>(id, Web::HTML::FileFilter {}, Web::HTML::AllowMultipleFiles::No), [](auto& reply) { return reply.selected_files().is_empty(); });
    expect_canceled_popup_request(make<Messages::HubClient::ViewRequestDatePicker>(id, "date"_utf16, Utf16String {}, Utf16String {}, Utf16String {}), [](auto& reply) { return !reply.picked_value().has_value(); });
    expect_canceled_popup_request(make<Messages::HubClient::ViewRequestConfirm>(id, view->url().origin(), "Continue?"_utf16), [](auto& reply) { return !reply.accepted(); });
    view->on_request_color_picker(1, Color::Black);
    EXPECT(!view->findChild<QDialog*>());
    EXPECT(view->findChild<QWidget*>("LadybirdJavaScriptDialogOverlay")->isHidden());
    EXPECT(popover->windowType() == Qt::Popup);
}

TEST_CASE(extension_popup_stays_open_for_external_url_confirmation)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto [popover, button] = open_extension_popup(window);
    auto* view = popover->findChild<WebContentView*>();
    VERIFY(view && view->on_request_external_url_confirmation);
    Optional<bool> answer;
    auto url = URL::Parser::basic_parse("web+test:example"sv).release_value();
    view->on_request_external_url_confirmation(url, view->url().origin(), "Test App"_string, [&](bool accepted) { answer = accepted; });
    QPointer dialog = view->findChild<QMessageBox*>();
    VERIFY(dialog && QTest::qWaitForWindowExposed(dialog));
    VERIFY(popover && popover->isVisible() && button->isChecked() && dialog);
    EXPECT(dialog->text().contains("Slow popup"));
    EXPECT(popover->windowType() == Qt::Tool);
    for (auto* choice : dialog->buttons()) {
        if (dialog->buttonRole(choice) == QMessageBox::AcceptRole) {
            choice->click();
            break;
        }
    }
    EXPECT(answer.value_or(false));
    EXPECT(popover && QApplication::activePopupWidget() == popover);
}

TEST_CASE(destroying_an_extension_popup_finishes_each_open_request_once)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    HubClientStub& ui = HubConnection::the();
    for (bool file_picker : { false, true }) {
        auto [popover, button] = open_extension_popup(window);
        auto* view = popover->findChild<WebContentView*>();
        VERIFY(view);
        auto pair = TRY_OR_FAIL(IPC::Transport::create_paired());
        auto receiver = TRY_OR_FAIL(pair.remote_handle.create_transport());
        auto send = [&](NonnullOwnPtr<IPC::Message> request) {
            request->set_request_id(1);
            request->set_reply_poster(IPC::ThreadSafeMessagePoster::create(*pair.local));
            EXPECT(!MUST(ui.handle(AK::move(request))));
        };
        if (file_picker) {
            send(make<Messages::HubClient::ViewRequestFilePicker>(popover->view_id(), Web::HTML::FileFilter {}, Web::HTML::AllowMultipleFiles::No));
            auto* picker = view->findChild<QFileDialog*>();
            VERIFY(picker && QTest::qWaitForWindowExposed(picker));
        } else {
            send(make<Messages::HubClient::ViewRequestConfirm>(popover->view_id(), view->url().origin(), "Continue?"_utf16));
            auto* buttons = view->findChild<QDialogButtonBox*>("LadybirdJavaScriptDialogButtons");
            VERIFY(buttons && buttons->isVisible());
        }
        VERIFY(popover);
        popover->dismiss();
        VERIFY(QTest::qWaitFor([&] { return !popover; }));
        EXPECT(!button->isChecked());

        pair.local->flush();
        receiver->wait_until_incoming_is_current();
        size_t replies = 0;
        receiver->read_as_many_messages_as_possible_without_blocking([&](auto&& message) {
            auto header = IPC::MessageHeader::read(message.bytes.bytes());
            EXPECT(header.has_value() && header->request_id == 1);
            ++replies;
        });
        EXPECT_EQ(replies, 1u);
    }
}

TEST_CASE(extension_popup_stays_open_when_the_page_that_asked_is_gone)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto [popover, button] = open_extension_popup(window);
    auto* view = popover->findChild<WebContentView*>();
    VERIFY(view);
    popover->set_page_size({ 100, 40 });
    HubClientStub& ui = HubConnection::the();

    auto expect_withdrawn_picker = [&](NonnullOwnPtr<IPC::Message> request, Function<void()> const& withdraw) {
        EXPECT(!MUST(ui.handle(AK::move(request))));
        QPointer picker = qobject_cast<QDialog*>(QApplication::activeModalWidget());
        VERIFY(picker && QTest::qWaitForWindowExposed(picker));
        VERIFY(popover && popover->isVisible() && button->isChecked());
        EXPECT(popover->windowType() == Qt::Tool);
        withdraw();
        EXPECT(QTest::qWaitFor([&] { return !picker || !picker->isVisible(); }));
        VERIFY(popover && popover->is_open());
        EXPECT(QApplication::activePopupWidget() == popover && button->isChecked());
        EXPECT(view->size() == QSize(100, 40));
    };
    expect_withdrawn_picker(make<Messages::HubClient::ViewRequestFilePicker>(popover->view_id(), Web::HTML::FileFilter {}, Web::HTML::AllowMultipleFiles::No), view->on_withdraw_file_picker);
    expect_withdrawn_picker(make<Messages::HubClient::ViewRequestDatePicker>(popover->view_id(), "date"_utf16, ""_utf16, ""_utf16, ""_utf16), view->on_withdraw_date_picker);

    EXPECT(!MUST(ui.handle(make<Messages::HubClient::ViewRequestConfirm>(popover->view_id(), view->url().origin(), "Continue?"_utf16))));
    auto* buttons = view->findChild<QDialogButtonBox*>("LadybirdJavaScriptDialogButtons");
    VERIFY(buttons && buttons->isVisible());
    EXPECT(view->height() > 40);
    view->on_withdraw_dialog();
    EXPECT(!buttons->isVisible());
    EXPECT(popover && popover->is_open() && view->size() == QSize(100, 40));
}

TEST_CASE(extension_popup_stays_dismissed_when_a_picker_finishes)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto [popover, button] = open_extension_popup(window);
    QPointer view = popover->findChild<WebContentView*>();
    VERIFY(view && view->on_request_date_picker);
    QTest::qWait(500);
    VERIFY(view);
    send_key_event(*view, QEvent::KeyPress, Qt::Key_D, Qt::NoModifier, "d");
    VERIFY(QTest::qWaitFor([] { return QApplication::activeModalWidget(); }));
    QPointer picker = qobject_cast<QDialog*>(QApplication::activeModalWidget());
    VERIFY(picker && QTest::qWaitForWindowExposed(picker));
    VERIFY(popover && view);
    auto size = view->size();
    popover->set_page_size({ 280, 120 });
    popover->dismiss();
    EXPECT(!popover->is_open());
    VERIFY(picker);
    picker->reject();
    EXPECT(popover && popover->windowType() == Qt::Tool);
    EXPECT(view && view->size() == size);
    EXPECT(QTest::qWaitFor([&] { return !popover; }));
    EXPECT(!button->isChecked());
}

TEST_CASE(extension_popup_receives_the_file_after_an_unhandled_picker_request)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto [popover, button] = open_extension_popup(window);
    QPointer view = popover->findChild<WebContentView*>();
    VERIFY(view);
    auto click_input = [&] {
        send_mouse_event(*view, QEvent::MouseButtonPress, Qt::LeftButton);
        send_mouse_event(*view, QEvent::MouseButtonRelease, Qt::NoButton);
    };

    auto show_picker = AK::move(view->on_request_file_picker);
    // The popup ignores input for the first 400ms after it's shown.
    QTest::qWait(500);
    VERIFY(view);
    click_input();
    VERIFY(QTest::qWaitFor([&] { return view && view->title() == "Canceled 1"_utf16; }));

    view->on_request_file_picker = AK::move(show_picker);
    auto open_picker = [&] {
        click_input();
        VERIFY(QTest::qWaitFor([] { return QApplication::activeModalWidget(); }));
        auto* picker = qobject_cast<QFileDialog*>(QApplication::activeModalWidget());
        // The offscreen plugin queues focus before exposure. Closing the picker before focus arrives closes the popup.
        VERIFY(picker && QTest::qWaitForWindowExposed(picker));
        VERIFY(popover && popover->isVisible() && button->isChecked());
        return picker;
    };
    auto* picker = open_picker();
    auto picker_parent_geometry = popover->geometry();
    popover->set_page_size({ 280, 120 });
    popover->set_page_size({ 260, 110 });
    EXPECT(popover->geometry() == picker_parent_geometry);
    picker->reject();
    VERIFY(view && popover);
    EXPECT_EQ(view->size(), QSize(260, 110));
    auto resized_geometry = popover->geometry();
    popover->set_page_size({ 260, 110 });
    EXPECT(popover->geometry() == resized_geometry);
    VERIFY(QTest::qWaitFor([&] { return view && view->title() == "Canceled 2"_utf16; }));

    auto popup_geometry = popover->geometry();
    picker = open_picker();
    popover->move(popover->pos() - QPoint(50, 0));
    VERIFY(popover->geometry() != popup_geometry);
    // QFileDialog::selectFile() leaves the file name alone while its field has focus.
    picker->setFocus();
    picker->selectFile(QFileInfo(__FILE__).dir().absoluteFilePath("Extensions/slow-popup/manifest.json"));
    VERIFY(!picker->selectedFiles().isEmpty());
    static_cast<QDialog&>(*picker).accept();
    EXPECT(popover && popover->geometry() == popup_geometry);
    VERIFY(view);
    QPointer buttons = view->findChild<QDialogButtonBox*>("LadybirdJavaScriptDialogButtons");
    VERIFY(QTest::qWaitFor([&] { return buttons && buttons->isVisible(); }));
    auto* title = view->findChild<QLabel*>("LadybirdJavaScriptDialogTitle");
    EXPECT(title && title->text() == "Slow popup says");
    buttons->button(QDialogButtonBox::Ok)->click();
    EXPECT(QTest::qWaitFor([&] { return view && view->title() == "manifest.json"_utf16; }));
    VERIFY(popover && popover->isVisible() && button->isChecked());
    EXPECT_EQ(QApplication::activePopupWidget(), popover.data());
    send_key_event(*view, QEvent::KeyPress, Qt::Key_Escape);
    EXPECT(QTest::qWaitFor([&] { return !popover; }));
}

>>>>>>> 9878285b8 (UI/Qt: Size background tabs as soon as they get a view)
TEST_CASE(escape_closes_find_in_page_after_clicking_the_page)
{
    Test::PageServer server([](StringView path) {
        if (path == "/slow"sv)
            return Test::PageResponse { .hold = true };
        return Test::PageResponse { .body = R"~~~(
            <title>Ready</title>
            one one
            <img src="/slow">
            <script>
                addEventListener("keydown", event => {
                    if (event.key === "Escape" && document.title === "Ready") {
                        event.preventDefault();
                        document.title = "Canceled";
                    }
                });
            </script>
        )~~~"sv };
    });
    auto& window = Application::the().new_window({ server.url("127.0.0.1"sv, "/"sv) });
    auto& view = window.view();
    VERIFY(QTest::qWaitFor([&] { return view.title() == "Ready"_utf16 && !server.held_requests_were_cancelled(); }));
    view.setFocus();
    VERIFY(view.hasFocus());

    send_key_event(view, QEvent::KeyPress, Qt::Key_F, Qt::ControlModifier, "f");
    VERIFY(QTest::qWaitFor([&] { return window.findChild<FindInPageWidget*>(); }));
    auto* bar = window.findChild<FindInPageWidget*>();
    auto* field = bar->findChild<QLineEdit*>();
    VERIFY(field && field->hasFocus());
    press_key_in_focused_widget(Qt::Key_Escape);
    EXPECT(!bar->isVisible());
    EXPECT(view.hasFocus());

    send_key_event(view, QEvent::KeyPress, Qt::Key_F, Qt::ControlModifier, "f");
    VERIFY(QTest::qWaitFor([&] { return field->hasFocus(); }));
    auto* result = bar->findChild<QLabel*>("LadybirdFindInPageResult");
    VERIFY(result);
    send_key_event(*field, QEvent::KeyPress, Qt::Key_O, Qt::NoModifier, "o");
    VERIFY(QTest::qWaitFor([&] { return result->text() == "1 of 2"; }));
    press_key_in_focused_widget(Qt::Key_Return);
    VERIFY(QTest::qWaitFor([&] { return result->text() == "2 of 2"; }));
    EXPECT(field->hasFocus());

    send_mouse_event(view, QEvent::MouseButtonPress, Qt::LeftButton);
    send_mouse_event(view, QEvent::MouseButtonRelease, Qt::NoButton);
    VERIFY(view.hasFocus());
    VERIFY(view.is_loading());
    press_key_in_focused_widget(Qt::Key_Escape);
    EXPECT(QTest::qWaitFor([&] { return view.title() == "Canceled"_utf16; }));
    EXPECT(bar->isVisible());

    press_key_in_focused_widget(Qt::Key_Escape);
    EXPECT(QTest::qWaitFor([&] { return !bar->isVisible(); }));
    EXPECT(view.hasFocus());
    EXPECT(view.is_loading());
    press_key_in_focused_widget(Qt::Key_Escape);
    EXPECT(QTest::qWaitFor([&] { return !view.is_loading(); }));
}

TEST_CASE(escape_does_not_close_a_find_bar_opened_after_keydown)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto& view = window.view();
    view.load_html(R"~~~(
        <title>Ready</title>
        <script>
            let escapes = 0;
            addEventListener("keydown", event => {
                if (event.key === "Escape") {
                    const end = performance.now() + 100;
                    while (performance.now() < end);
                    ++escapes;
                }
            });
            addEventListener("keyup", event => {
                if (event.key === "Escape")
                    document.title = String(escapes);
            });
        </script>
    )~~~"sv);
    VERIFY(QTest::qWaitFor([&] { return view.title() == "Ready"_utf16 && !view.is_loading(); }));
    view.setFocus();
    VERIFY(view.hasFocus());

    auto open_find_bar_and_click_page = [&] {
        window.show_find_in_page();
        auto* bar = window.findChild<FindInPageWidget*>();
        VERIFY(bar && bar->isVisible());
        send_mouse_event(view, QEvent::MouseButtonPress, Qt::LeftButton);
        send_mouse_event(view, QEvent::MouseButtonRelease, Qt::NoButton);
        VERIFY(view.hasFocus());
        return bar;
    };

    auto* bar = open_find_bar_and_click_page();
    press_key_in_focused_widget(Qt::Key_Escape);
    bar->close_bar();
    open_find_bar_and_click_page();
    send_key_event(view, QEvent::KeyRelease, Qt::Key_Escape);
    VERIFY(QTest::qWaitFor([&] { return view.title() == "1"_utf16; }));
    EXPECT(bar->isVisible());

    bar->close_bar();
    press_key_in_focused_widget(Qt::Key_Escape);
    open_find_bar_and_click_page();
    send_key_event(view, QEvent::KeyRelease, Qt::Key_Escape);
    VERIFY(QTest::qWaitFor([&] { return view.title() == "2"_utf16; }));
    EXPECT(bar->isVisible());
}

TEST_CASE(unhandled_external_address_without_search_keeps_the_current_page)
{
    auto url = URL::Parser::basic_parse("data:text/html,<title>Ready</title>"sv).release_value();
    auto& window = Application::the().new_window({ url });
    VERIFY(QTest::qWaitFor([&] { return window.view().title() == "Ready"_utf16 && !window.view().is_loading(); }));
    auto& tab = *window.current_tab();
    auto input = "ladybird-test-unhandled:<b>value</b>"_string;
    tab.location_edit().on_navigation(input, WebView::resolve_omnibox_destination(input, WebView::OmniboxDestinationKind::URL, {}, WebView::AppendTLD::No));

    auto notification = [&] { return tab.findChild<QWidget*>("LadybirdNotificationBar"); };
    VERIFY(QTest::qWaitFor([&] { return notification() && notification()->isVisible(); }));
    EXPECT_EQ(window.view().url(), url);
    auto* label = notification()->findChild<QLabel*>();
    VERIFY(label);
    EXPECT_EQ(label->textFormat(), Qt::PlainText);
    EXPECT(label->text().contains("ladybird-test-unhandled:<b>value</b>"));
    auto* button = notification()->findChild<QPushButton*>();
    VERIFY(button);
    button->click();
    EXPECT(QTest::qWaitFor([&] { return window.view().url().serialize() == "about:settings#search"sv; }));
    EXPECT(!notification() || !notification()->isVisible());
    window.close();
}

TEST_CASE(going_back_within_a_document_dismisses_the_address_bar_error)
{
    Test::PageServer server { [](StringView) { return Test::PageResponse { .body = "<title>Ready</title>"sv }; } };
    auto url = server.url("127.0.0.1"sv, "/"sv);
    auto& window = Application::the().new_window({ url });
    auto& view = window.view();
    auto& tab = *window.current_tab();
    VERIFY(QTest::qWaitFor([&] { return view.title() == "Ready"_utf16 && !view.is_loading(); }));

    auto url_with_fragment = url;
    url_with_fragment.set_fragment("fragment"sv);
    tab.navigate(url_with_fragment);
    VERIFY(QTest::qWaitFor([&] { return view.url() == url_with_fragment && !view.is_loading() && view.navigate_back_action().isEnabled(); }));

    tab.location_edit().on_navigation("ladybird-test-unhandled:value"_string, WebView::OmniboxExternalURL { *URL::Parser::basic_parse("ladybird-test-unhandled:value"sv), {} });
    auto shows_error = [&] {
        auto* notification = tab.findChild<QWidget*>("LadybirdNotificationBar");
        return notification && notification->isVisible();
    };
    VERIFY(QTest::qWaitFor(shows_error));

    // The document stays, so nothing is loaded.
    view.navigate_back_action().trigger();
    VERIFY(QTest::qWaitFor([&] { return view.url() == url; }));
    EXPECT(QTest::qWaitFor([&] { return !shows_error(); }));
    window.close();
}

TEST_CASE(alt_mnemonics_in_open_menus)
{
#if defined(AK_OS_MACOS)
    qt_set_sequence_auto_mnemonic(true);
#endif
    auto const previous_style = QApplication::style()->name();
    ChromeStyle::install_application_style();
    QPointer window = &Application::the().new_window({ URL::about_blank() });
    window->view().load_html("<title>Ready</title>"sv);
    VERIFY(QTest::qWaitFor([&] { return window->view().title() == "Ready"_utf16 && !window->view().is_loading(); }));
    auto* menu = window->ladybird_button().menu();
    VERIFY(menu);
    auto* bookmarks = Application::the().bookmarks_menu();

    for (auto modifier : { Qt::NoModifier, Qt::AltModifier }) {
        QTimer::singleShot(0, menu, [menu, bookmarks, modifier] {
            VERIFY(QApplication::activePopupWidget() == menu);
            if (modifier == Qt::AltModifier) {
                send_key_event(*menu, QEvent::KeyPress, Qt::Key_Alt);
                EXPECT_EQ(QApplication::activePopupWidget(), menu);
            }
            send_key_event(*menu, QEvent::KeyPress, Qt::Key_B, modifier, "b");
            EXPECT_EQ(QApplication::activePopupWidget(), bookmarks);
            if (modifier == Qt::NoModifier) {
                send_key_event(*bookmarks, QEvent::KeyPress, Qt::Key_Alt);
                EXPECT_EQ(QApplication::activePopupWidget(), bookmarks);
                send_key_event(*bookmarks, QEvent::KeyRelease, Qt::Key_Alt, Qt::AltModifier);

                auto* new_tab = Application::the().new_tab_action();
                auto global_position = menu->mapToGlobal(menu->actionGeometry(new_tab).center());
                QMouseEvent move(QEvent::MouseMove, bookmarks->mapFromGlobal(global_position), global_position, Qt::NoButton, Qt::NoButton, Qt::NoModifier);
                send_input_from_user(*bookmarks, move);
                EXPECT_EQ(menu->activeAction(), new_tab);
                EXPECT_EQ(QApplication::activePopupWidget(), bookmarks);
                send_key_event(*bookmarks, QEvent::KeyPress, Qt::Key_Alt);
                EXPECT_EQ(QApplication::activePopupWidget(), bookmarks);
            }
            bookmarks->close();
            menu->close();
        });
        send_mouse_event(window->ladybird_button(), QEvent::MouseButtonPress, Qt::LeftButton);
    }

    auto* bar = window->menuBar();
#if defined(AK_OS_MACOS)
    bar->show();
#endif
    window->activateWindow();
    VERIFY(QTest::qWaitFor([&] { return window->isActiveWindow(); }));
    send_key_event(*window, QEvent::ShortcutOverride, Qt::Key_Alt);
    send_key_event(*window, QEvent::KeyPress, Qt::Key_Alt);
    send_key_event(*window, QEvent::KeyRelease, Qt::Key_Alt, Qt::AltModifier);
    EXPECT(bar->hasFocus());

    auto expect_alt_to_close = [](QMenu& popup) {
        VERIFY(QApplication::activePopupWidget() == &popup);
        send_key_event(popup, QEvent::KeyPress, Qt::Key_Alt);
        EXPECT(!popup.isVisible());
        popup.close();
    };

    auto* file = bar->actions().first()->menu();
    send_key_event(*bar, QEvent::KeyPress, Qt::Key_Down);
    expect_alt_to_close(*file);

    bar->setActiveAction(bookmarks->menuAction());
    expect_alt_to_close(*bookmarks);

    QMenu context_menu;
    context_menu.addAction("Copy");
    context_menu.popup(window->pos());
    expect_alt_to_close(context_menu);

    window->close();
    EXPECT(QTest::qWaitFor([&] { return !window; }));
    VERIFY(QApplication::setStyle(previous_style));
#if defined(AK_OS_MACOS)
    qt_set_sequence_auto_mnemonic(false);
#endif
}

TEST_CASE(location_bar_drag_after_double_click_selects_whole_words)
{
    auto& window = Application::the().new_window({ URL::Parser::basic_parse("data:text/html,<title>Ready</title>"sv).release_value() });
    window.resize(1200, 720);
    VERIFY(QTest::qWaitFor([&] { return QApplication::activeWindow() == &window && window.view().title() == "Ready"_utf16 && !window.view().is_loading(); }));
    auto& field = window.current_tab()->location_edit();
    window.view().setFocus();
    field.set_url(URL::Parser::basic_parse("https://github.com/LadybirdBrowser/ladybird/issues/19210"sv).release_value());
    send_mouse_event(field, QEvent::MouseButtonPress, Qt::LeftButton);
    send_mouse_event(field, QEvent::MouseButtonRelease, Qt::NoButton);
    EXPECT(field.selectedText() == "https://github.com/LadybirdBrowser/ladybird/issues/19210");

    auto mouse = [&](QEvent::Type type, QString const& word, int offset) {
        auto index = field.text().indexOf(word);
        VERIFY(index >= 0);
        QPoint position { 0, field.rect().center().y() };
        while (position.x() < field.width() && field.cursorPositionAt(position) != index + offset)
            position.rx()++;
        VERIFY(position.x() < field.width());
        auto button = type == QEvent::MouseMove ? Qt::NoButton : Qt::LeftButton;
        auto buttons = type == QEvent::MouseButtonRelease ? Qt::NoButton : Qt::LeftButton;
        QMouseEvent event(type, position, field.mapToGlobal(position), button, buttons, Qt::NoModifier);
        send_input_from_user(field, event);
    };

    mouse(QEvent::MouseButtonDblClick, "ladybird", 4);
    EXPECT(field.selectedText() == "ladybird");
    mouse(QEvent::MouseMove, "/issues", 0);
    EXPECT(field.selectedText() == "ladybird/");
    mouse(QEvent::MouseMove, "issues", 2);
    EXPECT(field.selectedText() == "ladybird/issues");
    mouse(QEvent::MouseMove, "19210", 2);
    EXPECT(field.selectedText() == "ladybird/issues/19210");
    mouse(QEvent::MouseMove, "issues", 4);
    EXPECT(field.selectedText() == "ladybird/issues");
    mouse(QEvent::MouseMove, "github", 3);
    EXPECT(field.selectedText() == "github.com/LadybirdBrowser/ladybird");
    EXPECT_EQ(field.cursorPosition(), field.selectionStart());
    mouse(QEvent::MouseMove, "://", 1);
    EXPECT(field.selectedText() == "://github.com/LadybirdBrowser/ladybird");
    mouse(QEvent::MouseMove, "ladybird", 2);
    EXPECT(field.selectedText() == "ladybird");
    mouse(QEvent::MouseButtonRelease, "ladybird", 2);
    EXPECT(field.selectedText() == "ladybird");

    mouse(QEvent::MouseButtonPress, "github", 2);
    mouse(QEvent::MouseMove, "github", 5);
    mouse(QEvent::MouseButtonRelease, "github", 5);
    EXPECT(field.selectedText() == "thu");

    field.setText("one two three");
    mouse(QEvent::MouseButtonDblClick, "two", 1);
    mouse(QEvent::MouseButtonRelease, "two", 1);
    EXPECT(field.selectedText() == "two");
    mouse(QEvent::MouseButtonDblClick, "one", 1);
    mouse(QEvent::MouseMove, "two", 1);
    EXPECT(field.selectedText() == "one two");

    mouse(QEvent::MouseButtonPress, "three", 1);
    mouse(QEvent::MouseMove, "three", 4);
    mouse(QEvent::MouseButtonRelease, "three", 4);
    EXPECT(field.selectedText() == "hre");
}

TEST_CASE(extension_popup_that_is_not_shown_yet_closes_once_the_user_goes_on)
{
    auto& window = Application::the().new_window({ URL::about_blank(), URL::about_blank() });
    auto* button = button_of_slow_popup(window);
    VERIFY(button);

    auto open_popup = [&] {
        button->click();
        VERIFY(QTest::qWaitFor([&] { return extension_popover(window) != nullptr; }));
        QPointer popover = extension_popover(window);
        EXPECT(!popover->isVisible());
        EXPECT(button->isChecked());
        return popover;
    };

    auto popover = open_popup();
    button->click();
    EXPECT(!button->isChecked());
    // The Hub may tell that the popup is ready just as the user dismisses it.
    VERIFY(popover);
    popover->on_ready_to_show();
    EXPECT(!popover->isVisible());
    EXPECT(!button->isChecked());
    EXPECT(QTest::qWaitFor([&] { return !popover; }));

    // A press on the button does not close the popup before the click does, which would open it again.
    popover = open_popup();
    send_mouse_event(*button, QEvent::MouseButtonPress, Qt::LeftButton);
    VERIFY(popover);
    EXPECT(popover->is_open());
    send_mouse_event(*button, QEvent::MouseButtonRelease, Qt::NoButton);
    EXPECT(!button->isChecked());
    EXPECT(QTest::qWaitFor([&] { return !popover; }));
    EXPECT(!extension_popover(window));

    popover = open_popup();
    window.activate_tab(window.current_tab() == window.tab_at(0) ? 1 : 0);
    EXPECT(!button->isChecked());
    EXPECT(QTest::qWaitFor([&] { return !popover; }));

    // The popup would take the keyboard from the page that the user clicks or types in.
    auto& page = window.current_tab()->view();
    popover = open_popup();
    send_mouse_event(page, QEvent::MouseButtonPress, Qt::LeftButton);
    send_mouse_event(page, QEvent::MouseButtonRelease, Qt::NoButton);
    EXPECT(!button->isChecked());
    EXPECT(QTest::qWaitFor([&] { return !popover; }));

    popover = open_popup();
    send_key_event(page, QEvent::KeyPress, Qt::Key_A, Qt::NoModifier, "a");
    EXPECT(!button->isChecked());
    EXPECT(QTest::qWaitFor([&] { return !popover; }));

    // So does a shortcut that moves the focus, but not a modifier on its own.
    popover = open_popup();
    send_key_event(page, QEvent::ShortcutOverride, Qt::Key_F6);
    EXPECT(!button->isChecked());
    EXPECT(QTest::qWaitFor([&] { return !popover; }));

    popover = open_popup();
    send_key_event(page, QEvent::KeyPress, Qt::Key_Shift, Qt::ShiftModifier);
    VERIFY(popover);
    EXPECT(popover->is_open());
    // Nor does a key that the browser passes on again, as it does those that the page does not handle.
    QKeyEvent passed_on(QEvent::KeyPress, Qt::Key_B, Qt::NoModifier, "b");
    QApplication::sendEvent(page.parentWidget(), &passed_on);
    EXPECT(popover->is_open());
    button->click();
    EXPECT(QTest::qWaitFor([&] { return !popover; }));

    // The user may go on in another window, and come back to this one before the popup is ready.
    auto& other_window = Application::the().new_window({ URL::about_blank() });
    window.bring_to_front();
    VERIFY(QTest::qWaitFor([&] { return QApplication::activeWindow() == &window; }));
    popover = open_popup();
    send_mouse_event(other_window.current_tab()->view(), QEvent::MouseButtonPress, Qt::LeftButton);
    send_mouse_event(other_window.current_tab()->view(), QEvent::MouseButtonRelease, Qt::NoButton);
    EXPECT(!button->isChecked());
    EXPECT(QTest::qWaitFor([&] { return !popover; }));
}

static QPointer<ExtensionWindow> open_extension_window()
{
    return as_if<ExtensionWindow>(open_popup_window(request_for_popup_window("moz-extension://4b1d5a0e-5a3c-4a52-8e4c-1d1f0f3f8a11/page.html"sv)));
}

// Qt can move a window while it's being made: On macOS, making its view creates its native window, and when that
// lands on another screen, the move arrives before the window has its view.
TEST_CASE(an_extension_window_moved_before_it_has_its_view_opens)
{
    class MoveWhileMakingWindow final : public QObject {
    public:
        bool eventFilter(QObject* object, QEvent* event) override
        {
            auto* window = as_if<ExtensionWindow>(object);
            if (!window || event->type() != QEvent::ChildAdded || m_has_moved)
                return false;
            m_has_moved = true;
            QMoveEvent move_event({ 40, 40 }, window->pos());
            QApplication::sendEvent(window, &move_event);
            QResizeEvent resize_event({ 500, 400 }, window->size());
            QApplication::sendEvent(window, &resize_event);
            return false;
        }

        bool m_has_moved { false };
    };

    MoveWhileMakingWindow filter;
    qApp->installEventFilter(&filter);
    auto window = open_extension_window();
    qApp->removeEventFilter(&filter);
    EXPECT(filter.m_has_moved);
    VERIFY(window);
    EXPECT(window->isVisible());

    window->close();
    EXPECT(QTest::qWaitFor([&] { return !window; }));
}

TEST_CASE(background_focus_user_initiated_update_offers)
{
    auto& application = Application::the();
    auto& browser = application.new_window({ URL::about_blank() });
    VERIFY(QTest::qWaitFor([&] { return browser.isActiveWindow(); }));
    UpdateOfferObserver observer;
    auto simulate_restart = [&] {
        for (auto* action : application.debug_menu()->actions()) {
            if (action->text() == "Simulate Restart After Update")
                action->trigger();
        }
    };
    auto check_offer = [&](auto offer) {
        observer.alerted = nullptr;
        offer();
        auto* popup = as_if<MessagePopover>(QApplication::activePopupWidget());
        EXPECT(popup && popup->isVisible());
        EXPECT(!observer.alerted);
        if (popup) {
            EXPECT_EQ(popup->parentWidget()->window(), &browser);
            popup->close_immediately();
        }
    };
    auto user_request = [&] { application.offer_restart_after_update(WebView::UpdateCheckTrigger::UserInitiated); };
#if defined(LADYBIRD_HAS_UPDATE_CHECK)
    check_offer([] {
        HubClientStub& ui = HubConnection::the();
        ui.app_display_update_check_result(WebView::UpdateCheckResult::Kind::UpdateAvailable, "1.2.3"_string, {}, WebView::InstallMethod::Source, WebView::UpdateCheckTrigger::UserInitiated);
    });
#endif
    check_offer(user_request);
    check_offer(simulate_restart);

    observer.application_active = true;
    auto extension = open_extension_window();
    VERIFY(extension);
    VERIFY(QTest::qWaitFor([&] { return extension->isActiveWindow(); }));
    check_offer(user_request);
    check_offer(simulate_restart);
    extension->close();
    browser.close();
}

// The start of a load cancels the close of its window, so a test that closes one has to wait for its page.
static BrowserWindow& open_window_with_loaded_page()
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto& view = window.view();
    view.load_html("<title>Ready</title>"sv);
    VERIFY(QTest::qWaitFor([&] { return view.title() == "Ready"_utf16 && !view.is_loading(); }));
    return window;
}

TEST_CASE(a_page_shows_one_color_picker_at_a_time)
{
    QPointer window = &open_window_with_loaded_page();
    auto& view = window->current_tab()->view();

    view.on_request_color_picker(1, Color::Red);
    QPointer picker = view.findChild<QColorDialog*>();
    VERIFY(picker && picker->isVisible());
    view.on_request_color_picker(2, Color::Blue);
    EXPECT_EQ(view.findChildren<QColorDialog*>().size(), 1);

    static_cast<QDialog&>(*picker).accept();
    EXPECT(QTest::qWaitFor([&] { return !picker; }));
    view.on_request_color_picker(3, Color::Blue);
    EXPECT_EQ(view.findChildren<QColorDialog*>().size(), 1);
    window->close();
    VERIFY(QTest::qWaitFor([&] { return !window; }));
}

TEST_CASE(a_picker_closes_when_the_frame_that_opened_it_is_removed)
{
    auto check_picker = [&]<typename Picker>(StringView type, Picker*) {
        bool remove_frame = false;
        auto frame = MUST(String::formatted(R"(
            <!doctype html>
            <input type="{}">
            <script>
                onclick = () => document.querySelector("input").showPicker();
                requestAnimationFrame(() => requestAnimationFrame(() => parent.postMessage("Ready", "*")));
            </script>
        )"sv,
            type));
        Test::PageServer server([&](StringView path) {
            if (path == "/remove-frame"sv)
                return Test::PageResponse { .body = remove_frame ? "yes"sv : "no"sv };
            if (path == "/frame"sv)
                return Test::PageResponse { .body = frame };
            return Test::PageResponse { .body = R"(
                <!doctype html>
                <style>
                    body { margin: 0 }
                    iframe { border: 0; width: 100vw; height: 100vh }
                </style>
                <iframe></iframe>
                <script>
                    const frame = document.querySelector("iframe");
                    onmessage = event => document.title = event.data;
                    frame.src = "http://127.0.0.1:" + location.port + "/frame";
                    const timer = setInterval(async () => {
                        const response = await fetch("/remove-frame");
                        if (await response.text() !== "yes")
                            return;
                        clearInterval(timer);
                        frame.remove();
                    }, 50);
                </script>
            )"sv };
        });
        QPointer window = &Application::the().new_window({ server.url("localhost"sv, "/"sv) });
        auto& view = window->current_tab()->view();
        VERIFY(QTest::qWaitFor([&] { return view.title() == "Ready"_utf16; }));
        send_mouse_event(view, QEvent::MouseButtonPress, Qt::LeftButton);
        send_mouse_event(view, QEvent::MouseButtonRelease, Qt::NoButton);

        QPointer<Picker> picker;
        VERIFY(QTest::qWaitFor([&] {
            picker = view.template findChild<Picker*>();
            return picker && picker->isVisible();
        }));
        remove_frame = true;
        EXPECT(QTest::qWaitFor([&] { return !picker || !picker->isVisible(); }));
        window->close();
        VERIFY(QTest::qWaitFor([&] { return !window; }));
    };
    check_picker("color"sv, static_cast<QColorDialog*>(nullptr));
    check_picker("file"sv, static_cast<QFileDialog*>(nullptr));
}

TEST_CASE(a_date_picker_closes_when_its_page_is_gone)
{
    QPointer window = &open_window_with_loaded_page();
    auto& view = window->current_tab()->view();
    view.on_request_date_picker(1, "date"_utf16, {}, {}, {});
    QPointer picker = view.findChild<QDialog*>();
    VERIFY(picker && picker->isVisible());
    HubClientStub& ui = HubConnection::the();
    ui.view_withdraw_date_picker(view.view_id());
    EXPECT(QTest::qWaitFor([&] { return !picker; }));
    window->close();
    VERIFY(QTest::qWaitFor([&] { return !window; }));
}

TEST_CASE(only_the_popup_of_an_extension_page_opens_without_a_browser_window)
{
    auto window = open_extension_window();
    VERIFY(window);
    EXPECT(window->isVisible());
    EXPECT(window->windowTitle().endsWith("Extension"));

    EXPECT(is<BrowserWindow>(open_popup_window(request_for_popup_window("about:blank"sv))));

    window->close();
    EXPECT(QTest::qWaitFor([&] { return !window; }));
}

TEST_CASE(popup_window_without_a_url_is_not_named_after_the_extension_that_opened_it)
{
    auto& settings = Application::settings();
    auto new_tab_page_url = settings.new_tab_page_url();
    settings.set_new_tab_page_url(URL::Parser::basic_parse("moz-extension://9c0f1e52-7f0b-4c55-a3f7-2f6f3d1b6c22/new-tab.html"sv).release_value());

    auto request = request_for_popup_window("about:blank"sv);
    request.urls.clear();
    EXPECT(is<BrowserWindow>(open_popup_window(request)));

    settings.set_new_tab_page_url(new_tab_page_url);
}

TEST_CASE(extensions_change_and_close_the_window_of_their_page)
{
    auto& browser_window = Application::the().new_window({ URL::about_blank() });
    auto window = open_extension_window();
    VERIFY(window);

    auto request_of_kind = [](WebView::WindowRequest::Kind kind) {
        WebView::WindowRequest request;
        request.kind = kind;
        return request;
    };
    auto activate = request_of_kind(WebView::WindowRequest::Kind::ActivateTab);
    activate.view_id = window->view().view_id();
    EXPECT(!do_window_request(activate).has_value());

    auto pin = request_of_kind(WebView::WindowRequest::Kind::SetTabPinned);
    pin.view_id = window->view().view_id();
    pin.pinned = true;
    EXPECT(do_window_request(pin).has_value());

    auto move_out = request_of_kind(WebView::WindowRequest::Kind::MoveTabs);
    move_out.moves.append({ window->view().view_id(), browser_window.hub_window_key(), 0 });
    EXPECT(do_window_request(move_out).has_value());

    auto move_in = request_of_kind(WebView::WindowRequest::Kind::MoveTabs);
    move_in.moves.append({ browser_window.view().view_id(), window->hub_window_key(), 0 });
    EXPECT(do_window_request(move_in).has_value());
    EXPECT_EQ(browser_window.tab_count(), 1);

    auto resize = request_of_kind(WebView::WindowRequest::Kind::ChangeWindow);
    resize.window_key = window->hub_window_key();
    resize.width = 432;
    resize.height = 321;
    EXPECT(!do_window_request(resize).has_value());
    EXPECT_EQ(window->frameGeometry().width(), 432);
    EXPECT_EQ(window->frameGeometry().height(), 321);

    auto remove = request_of_kind(WebView::WindowRequest::Kind::RemoveWindow);
    remove.window_key = window->hub_window_key();
    EXPECT(!do_window_request(remove).has_value());
    EXPECT(QTest::qWaitFor([&] { return !window; }));
    EXPECT(browser_window.isVisible());
}

TEST_CASE(extension_window_names_the_site_once_its_page_leaves_the_extension)
{
    auto window = open_extension_window();
    VERIFY(window);
    auto* site_label = window->findChild<QLabel*>({}, Qt::FindDirectChildrenOnly);
    VERIFY(site_label);
    EXPECT(!site_label->isVisible());

    window->view().load(URL::Parser::basic_parse("data:text/html,Site"sv).release_value());
    EXPECT(QTest::qWaitFor([&] { return site_label->isVisible(); }));
    EXPECT_EQ(site_label->text(), "data:");
    // The label names the page as soon as it starts to load, but a load that starts before the page commits can be lost.
    EXPECT(QTest::qWaitFor([&] { return window->view().url().scheme() == "data"sv; }));

    // A site can write into the about:blank that it goes on to, so that one is not the extension either.
    window->view().load(URL::about_blank());
    EXPECT(QTest::qWaitFor([&] { return site_label->text() == "about:"; }));
    EXPECT(site_label->isVisible());

    window->close();
    EXPECT(QTest::qWaitFor([&] { return !window; }));
}

TEST_CASE(extension_window_tells_what_its_page_uses)
{
    auto window = open_extension_window();
    VERIFY(window);
    auto shown_labels = [&] {
        auto labels = window->findChildren<QLabel*>(Qt::FindDirectChildrenOnly);
        labels.removeIf([](auto* label) { return !label->isVisible(); });
        return labels;
    };
    auto shown_texts = [&] {
        QStringList texts;
        for (auto* label : shown_labels())
            texts.append(label->text());
        return texts;
    };
    auto set_in_use = [&](bool microphone, bool camera) {
        auto state = HubConnection::the().view_description(window->view().view_id());
        state.uses_microphone_indicator_visible = microphone;
        state.uses_camera_indicator_visible = camera;
        window->view().set_state(move(state));
        window->view().on_tab_indicator_change(WebView::TabIndicator::UsingMicrophone, microphone);
        window->view().on_tab_indicator_change(WebView::TabIndicator::UsingCamera, camera);
    };
    EXPECT(shown_texts().isEmpty());

    set_in_use(false, true);
    EXPECT_EQ(shown_texts(), QStringList { "Using your camera" });
    set_in_use(true, true);
    EXPECT_EQ(shown_texts(), QStringList { QStringLiteral("Using your microphone \u00B7 Using your camera") });

    // A narrow window still tells all of it.
    auto& in_use_label = *shown_labels().first();
    window->resize(120, 400);
    EXPECT(QTest::qWaitFor([&] {
        auto needed = in_use_label.fontMetrics().boundingRect(QRect { 0, 0, in_use_label.width(), 1000 }, Qt::TextWordWrap, in_use_label.text());
        return window->width() < 200 && in_use_label.height() >= needed.height();
    }));

    set_in_use(false, false);
    EXPECT(shown_texts().isEmpty());

    window->close();
    EXPECT(QTest::qWaitFor([&] { return !window; }));
}

TEST_CASE(extension_window_shows_the_permission_prompts_of_its_page)
{
    auto window = open_extension_window();
    VERIFY(window);
    VERIFY(QTest::qWaitFor([&] { return QApplication::activeWindow() == window; }));

    auto is_showing_prompt = [&] {
        return any_of(window->findChildren<QWidget*>(), [](auto* widget) { return widget->isVisible() && is<PermissionPromptPopover>(widget); });
    };
    WebView::PermissionPromptRequest request { Web::Permissions::PermissionName::Geolocation, URL::about_blank().origin() };
    // The offscreen platform gives the focus to a popup, which makes its window inactive on macOS, and that holds the
    // prompt back. So the prompt has to be there before events are handled.
    window->view().on_request_permission(request, [](auto) { });
    EXPECT(is_showing_prompt());

    window->view().on_cancel_permission_prompt(request);
    EXPECT(QTest::qWaitFor([&] { return !is_showing_prompt(); }));

    window->close();
    EXPECT(QTest::qWaitFor([&] { return !window; }));
}

TEST_CASE(close_check_of_an_extension_window_approves_only_the_page_that_it_asked)
{
    auto window = open_extension_window();
    VERIFY(window);
    // A page counts as one that needs the check until it has told, so this waits for the script to have run.
    window->view().load_html("<script>addEventListener('beforeunload', () => {}); document.title = 'Ready';</script>"sv);
    EXPECT(QTest::qWaitFor([&] { return window->windowTitle() == "Ready - Extension"; }));
    EXPECT(QTest::qWaitFor([&] { return window->view().needs_beforeunload_check(); }));

    Optional<bool> approved;
    window->request_close_preflight([&](bool is_approved) { approved = is_approved; });
    EXPECT(!approved.has_value());
    window->cancel_window_close_preflight();
    EXPECT_EQ(approved, false);

    // The page answers in order, so its answer to the canceled check is here once it answered this one.
    auto is_answered = false;
    window->view().request_close_preflight([&](bool) { is_answered = true; });
    VERIFY(QTest::qWaitFor([&] { return is_answered; }));
    EXPECT(!window->is_window_close_approved());
    EXPECT_EQ(approved, false);

    window->request_close_preflight([&](bool is_approved) { approved = is_approved; });
    VERIFY(QTest::qWaitFor([&] { return approved == true; }));
    EXPECT(window->is_window_close_approved());
    window->view().load_html("Next page"sv);
    EXPECT(QTest::qWaitFor([&] { return !window->is_window_close_approved(); }));

    window->close();
    EXPECT(QTest::qWaitFor([&] { return !window; }));
}

static JavaScriptDialog& dialog_of_page(auto const& window)
{
    for (auto* widget : window.view().template findChildren<QWidget*>()) {
        if (auto* dialog = as_if<JavaScriptDialog>(widget))
            return *dialog;
    }
    VERIFY_NOT_REACHED();
}

TEST_CASE(extension_window_shows_the_dialogs_of_its_page)
{
    auto window = open_extension_window();
    VERIFY(window);
    auto& dialog = dialog_of_page(*window);

    // The title changes only once the page goes on, after the user closed its dialog.
    window->view().load_html("<script>alert('Hello'); document.title = 'Done';</script>"sv);
    EXPECT(QTest::qWaitFor([&] { return dialog.type() == JavaScriptDialog::Type::Alert; }));
    press_key_in_focused_widget(Qt::Key_Escape);
    EXPECT(QTest::qWaitFor([&] { return window->windowTitle() == "Done - Extension"; }));

    window->close();
    EXPECT(QTest::qWaitFor([&] { return !window; }));
}

static void press_key_in_page(auto& window)
{
    QKeyEvent press(QEvent::KeyPress, Qt::Key_A, Qt::NoModifier, "a");
    QApplication::sendEvent(&window.view(), &press);
}

// Opens a window whose page asks the user before it goes, and adds each key press to its title.
static QPointer<ExtensionWindow> open_extension_window_that_asks_to_stay()
{
    auto window = open_extension_window();
    VERIFY(window);
    window->view().load_html(R"~~~(
        <title>Draft</title>
        <script>
            addEventListener('beforeunload', event => event.preventDefault());
            addEventListener('keydown', event => document.title += event.key);
        </script>
    )~~~"sv);
    VERIFY(QTest::qWaitFor([&] { return window->windowTitle() == "Draft - Extension"; }));

    // A page can only ask a user who has interacted with it.
    press_key_in_page(*window);
    VERIFY(QTest::qWaitFor([&] { return window->windowTitle() == "Drafta - Extension"; }));
    return window;
}

TEST_CASE(extension_window_waits_for_the_user_to_let_its_page_go)
{
    auto window = open_extension_window_that_asks_to_stay();
    auto& dialog = dialog_of_page(*window);
    auto is_asking = [&] { return dialog.type() == JavaScriptDialog::Type::BeforeUnload; };

    window->close();
    VERIFY(QTest::qWaitFor(is_asking));
    window->close();
    EXPECT(window->isVisible());
    VERIFY(is_asking());

    press_key_in_focused_widget(Qt::Key_Escape);
    EXPECT(!is_asking());
    EXPECT(window->isVisible());

    window->close();
    VERIFY(QTest::qWaitFor(is_asking));
    dialog.accept();
    EXPECT(QTest::qWaitFor([&] { return !window; }));
}

// Opens a window whose page keeps its process busy for a while before it lets the window close.
static QPointer<ExtensionWindow> open_extension_window_that_answers_late()
{
    auto window = open_extension_window();
    VERIFY(window);
    window->view().load_html(R"~~~(
        <script>
            addEventListener('beforeunload', () => {
                const end = performance.now() + 2000;
                while (performance.now() < end);
            });
            document.title = 'Busy';
        </script>
    )~~~"sv);
    VERIFY(QTest::qWaitFor([&] { return window->windowTitle() == "Busy - Extension"; }));
    return window;
}

TEST_CASE(extension_window_closes_without_a_page_that_does_not_respond)
{
    auto window = open_extension_window_that_answers_late();

    window->close();
    QTest::qWait(100);
    VERIFY(window);
    EXPECT(window->isVisible());
    window->close();
    EXPECT(QTest::qWaitFor([&] { return !window; }, 1000));
}

// Runs a download while the window is the only one, as only the last window asks about downloads, and answers each such
// question by keeping the window open.
class DownloadInLastWindow {
public:
    explicit DownloadInLastWindow(QWidget& window)
    {
        for (auto* widget : QApplication::topLevelWidgets()) {
            if (widget != &window && widget->isVisible() && is<HubWindow>(*widget)) {
                widget->hide();
                m_other_windows.append(widget);
            }
        }

        m_download.id = 1;
        m_download.url = URL::about_blank();
        m_download.status = WebView::FileDownloader::DownloadStatus::InProgress;
        RemoteDownloads::the().did_add(m_download);

        QObject::connect(&m_answer, &QTimer::timeout, [this] {
            if (auto* question = qobject_cast<QMessageBox*>(QApplication::activeModalWidget())) {
                ++m_questions;
                question->reject();
            }
        });
        m_answer.start(10);
    }

    ~DownloadInLastWindow()
    {
        RemoteDownloads::the().did_remove(m_download.id, m_download.is_private);
        for (auto& window : m_other_windows) {
            if (window)
                window->show();
        }
    }

    int questions() const { return m_questions; }

private:
    Vector<QPointer<QWidget>> m_other_windows;
    Hub::DownloadState m_download {};
    QTimer m_answer;
    int m_questions { 0 };
};

TEST_CASE(extension_window_that_stays_open_for_a_download_keeps_its_page)
{
    auto window = open_extension_window_that_asks_to_stay();
    auto& dialog = dialog_of_page(*window);

    window->close();
    VERIFY(QTest::qWaitFor([&] { return dialog.type() == JavaScriptDialog::Type::BeforeUnload; }));
    {
        DownloadInLastWindow download { *window };
        dialog.accept();
        EXPECT(QTest::qWaitFor([&] { return download.questions() == 1; }));
        VERIFY(window);
        EXPECT(window->isVisible());
        press_key_in_page(*window);
        EXPECT(QTest::qWaitFor([&] { return window->windowTitle() == "Draftaa - Extension"; }));
        EXPECT_EQ(download.questions(), 1);
    }

    window->close();
    VERIFY(QTest::qWaitFor([&] { return dialog.type() == JavaScriptDialog::Type::BeforeUnload; }));
    dialog.accept();
    EXPECT(QTest::qWaitFor([&] { return !window; }));
}

TEST_CASE(extension_window_that_is_closed_twice_still_asks_about_a_download)
{
    auto window = open_extension_window();
    VERIFY(window);
    window->view().load_html("<title>Ready</title>"sv);
    VERIFY(QTest::qWaitFor([&] { return window->windowTitle() == "Ready - Extension" && !window->view().needs_beforeunload_check(); }));
    {
        DownloadInLastWindow download { *window };
        // The page agrees at once, so the second close comes before the user was asked about the download.
        window->close();
        window->close();
        EXPECT(window->isVisible());
        EXPECT(QTest::qWaitFor([&] { return download.questions() == 1; }));
        QTest::qWait(100);
        VERIFY(window);
        EXPECT(window->isVisible());
        EXPECT_EQ(download.questions(), 1);
    }

    window->close();
    EXPECT(QTest::qWaitFor([&] { return !window; }));
}

TEST_CASE(extension_window_asks_about_a_download_once_if_its_page_does_not_respond)
{
    auto window = open_extension_window_that_answers_late();
    {
        DownloadInLastWindow download { *window };
        window->close();
        QTest::qWait(100);
        window->close();
        VERIFY(window);
        EXPECT_EQ(download.questions(), 1);

        // The page answers in order, so its answer to the first close is here once it answered this one.
        auto is_answered = false;
        window->view().request_close_preflight([&](bool) { is_answered = true; });
        VERIFY(QTest::qWaitFor([&] { return is_answered; }, 10000));
        QTest::qWait(100);
        VERIFY(window);
        EXPECT(window->isVisible());
        EXPECT_EQ(download.questions(), 1);
    }

    window->close();
    EXPECT(QTest::qWaitFor([&] { return !window; }));
}

#if !defined(AK_OS_MACOS)
// On macOS, this would hold the cursor of the user, even on the offscreen platform.
TEST_CASE(extension_window_tells_who_locked_the_pointer)
{
    auto window = open_extension_window();
    VERIFY(window);
    VERIFY(QTest::qWaitFor([&] { return window->view().hasFocus(); }));
    auto* toast = window->findChild<ExclusiveAccessToast*>();
    VERIFY(toast);

    window->view().on_pointer_lock_change(true, "example.com"_string);
    EXPECT(toast->isVisible());
    window->view().on_pointer_lock_change(false, {});
    EXPECT(!toast->isVisible());

    window->close();
    EXPECT(QTest::qWaitFor([&] { return !window; }));
}
#endif

TEST_CASE(close_action_closes_the_active_extension_window)
{
    auto& browser_window = Application::the().new_window({ URL::about_blank() });
    auto window = open_extension_window();
    VERIFY(window);
    EXPECT(QTest::qWaitFor([&] { return QApplication::activeWindow() == window; }));

    for (auto* action : window->actions()) {
        if (action->shortcuts().contains(QKeySequence(Qt::CTRL | Qt::Key_W)))
            action->trigger();
    }
    EXPECT(QTest::qWaitFor([&] { return !window; }));
    EXPECT_EQ(browser_window.tab_count(), 1);
}

TEST_CASE(extension_shortcut_toggles_the_sidebar_through_the_hub)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto& hub = HubConnection::the();
    hub.async_ui_did_start();
    auto shortcut = "Alt+Shift+U"_string;
    VERIFY(QTest::qWaitFor([&] { return hub.extension_shortcuts(false).contains_slow(shortcut); }));

    window.activate_extension_command(shortcut);
    VERIFY(QTest::qWaitFor([&] { return window.tab_widget().extension_side_panel() != nullptr; }));
    EXPECT_EQ(window.tab_widget().extension_side_panel()->extension_id(), slow_popup_extension_id);
    window.activate_extension_command(shortcut);
    EXPECT(QTest::qWaitFor([&] { return window.tab_widget().extension_side_panel() == nullptr; }));
}

TEST_CASE(hub_closes_an_extension_sidebar_when_its_view_is_destroyed)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto& hub = HubConnection::the();
    auto tab_id = window.view().view_id();
    hub.async_ui_did_start();
    hub.async_extension_action_clicked(tab_id, MUST(String::from_utf8(slow_popup_extension_id)), true);
    VERIFY(QTest::qWaitFor([&] { return window.tab_widget().extension_side_panel() != nullptr; }));
    auto& panel = *window.tab_widget().extension_side_panel();
    EXPECT_EQ(panel.extension_id(), slow_popup_extension_id);
    auto panel_id = panel.view().view_id();
    EXPECT_NE(panel_id, tab_id);

    hub.async_destroy_view(panel_id);
    EXPECT(QTest::qWaitFor([&] { return !window.extension_side_panel(panel_id); }));
    EXPECT(!hub.view_session_history_snapshot(panel_id).has_value());
    EXPECT(hub.view_session_history_snapshot(tab_id).has_value());
}

TEST_CASE(extension_side_panels_follow_the_window_geometry_even_when_hidden)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    window.resize(1100, 720);
    QCoreApplication::processEvents();
    auto& panel = window.open_extension_side_panel({}, "example"_string);
    auto check_geometry = [&](WebContentView& view) {
        view.load_html("<script>document.title = [outerWidth, outerHeight, screenX, screenY].join(',')</script>"sv);
        EXPECT(QTest::qWaitFor([&] {
            return view.title().to_utf8() == MUST(String::formatted("{},{},{},{}", window.width(), window.height(), window.x(), window.y()));
        }));
    };
    check_geometry(panel.view());

    auto& other = window.open_extension_side_panel({}, "example"_string);
    window.resize(950, 650);
    window.move(window.pos() + QPoint { 15, 20 });
    QCoreApplication::processEvents();
    EXPECT(!panel.isVisible());
    check_geometry(panel.view());
    check_geometry(other.view());
    window.close_extension_side_panel(other);
    window.close_extension_side_panel(panel);
}

TEST_CASE(extension_side_panel_shares_the_page_row_across_tabs)
{
    Application::settings().set_appearance({ .show_bookmarks_bar = WebView::ShowBookmarksBar::Always });
    auto& window = Application::the().new_window({ URL::about_blank(), URL::about_blank() });
    window.resize(1100, 720);
    window.activate_tab(0);
    QCoreApplication::processEvents();
    auto page_width = window.view().width();
    auto& panel = window.open_extension_side_panel({}, "example"_string);
    EXPECT(QTest::qWaitFor([&] { return window.view().width() == page_width - 320; }));
    EXPECT_EQ(panel.mapTo(&window, QPoint {}).y(), window.view().mapTo(&window, QPoint {}).y());
    EXPECT(panel.mapTo(&window, QPoint {}).y() >= window.bookmarks_bar().mapTo(&window, QPoint {}).y() + window.bookmarks_bar().height());
    EXPECT(panel.view().on_request_alert);
    EXPECT(panel.view().on_request_file_picker);
    EXPECT(panel.view().on_request_permission);
    EXPECT_NE(panel.view().page_host(), window.view().page_host());
    EXPECT(panel.view().is_shown_by_page_host());

    window.activate_tab(1);
    EXPECT(QTest::qWaitFor([&] { return window.view().width() == page_width - 320; }));
    auto& other = window.open_extension_side_panel({}, "example"_string);
    EXPECT(!panel.isVisible());
    EXPECT(other.isVisible());
    auto* host = panel.view().page_host();
    window.set_extension_side_panel_visible(panel, true);
    EXPECT(!other.isVisible());
    EXPECT(panel.isVisible());
    EXPECT_EQ(panel.view().page_host(), host);
    window.close_extension_side_panel(other);
    EXPECT(panel.isVisible());

    auto* handle = panel.childAt(1, 10);
    VERIFY(handle);
    EXPECT_EQ(handle->width(), 4);
    auto start = handle->mapToGlobal(QPoint { 1, 10 });
    auto drag = [&](QEvent::Type type, QPoint position, Qt::MouseButton button, Qt::MouseButtons buttons) {
        QMouseEvent event(type, handle->mapFromGlobal(position), position, button, buttons, Qt::NoModifier);
        QCoreApplication::sendEvent(handle, &event);
    };
    auto end = start - QPoint { 180, 0 };
    drag(QEvent::MouseButtonPress, start, Qt::LeftButton, Qt::LeftButton);
    drag(QEvent::MouseMove, end, Qt::NoButton, Qt::LeftButton);
    drag(QEvent::MouseButtonRelease, end, Qt::LeftButton, Qt::NoButton);
    EXPECT(QTest::qWaitFor([&] { return panel.width() == 500 && window.view().width() == page_width - 500; }));
    EXPECT_EQ(Application::settings().tab_settings().extension_side_panel_width.value_or(0), 500);

    window.resize(900, 720);
    EXPECT(QTest::qWaitFor([&] { return panel.width() == 450; }));
    start = handle->mapToGlobal(QPoint { 1, 10 });
    drag(QEvent::MouseButtonPress, start, Qt::LeftButton, Qt::LeftButton);
    drag(QEvent::MouseButtonRelease, start, Qt::LeftButton, Qt::NoButton);
    EXPECT_EQ(Application::settings().tab_settings().extension_side_panel_width.value_or(0), 500);
    drag(QEvent::MouseButtonPress, start, Qt::LeftButton, Qt::LeftButton);
    drag(QEvent::MouseMove, start - QPoint { 10, 0 }, Qt::NoButton, Qt::LeftButton);
    drag(QEvent::MouseButtonRelease, start - QPoint { 10, 0 }, Qt::LeftButton, Qt::NoButton);
    window.resize(1100, 720);
    EXPECT(QTest::qWaitFor([&] { return panel.width() == 500; }));

    panel.set_panel_width(800);
    EXPECT(QTest::qWaitFor([&] { return panel.width() == window.width() / 2 && window.view().width() == page_width - panel.width(); }));
    window.resize(900, 720);
    EXPECT(QTest::qWaitFor([&] { return panel.width() == window.width() / 2; }));
    panel.set_panel_width(100);
    EXPECT(QTest::qWaitFor([&] { return panel.width() == 200; }));
    window.resize(1100, 720);
    EXPECT(QTest::qWaitFor([&] { return window.view().width() == page_width - 200; }));
    auto* close_button = panel.findChild<QToolButton*>("closeButton");
    VERIFY(close_button);
    EXPECT_EQ(close_button->focusPolicy(), Qt::NoFocus);
    close_button->click();
    EXPECT(QTest::qWaitFor([&] { return window.view().width() == page_width; }));
    auto& reopened = window.open_extension_side_panel({}, "example"_string);
    EXPECT_EQ(reopened.width(), 500);
    window.close_extension_side_panel(reopened);
    auto tabs = Application::settings().tab_settings();
    tabs.extension_side_panel_width.clear();
    Application::settings().set_tab_settings(tabs);
}

TEST_CASE(extension_icon_keeps_its_pixels_when_its_bitmap_changes)
{
    struct PixelLayout {
        Gfx::BitmapFormat format;
        Gfx::AlphaType alpha_type;
    };
    auto fill = [](Gfx::Bitmap& bitmap, Gfx::Color color) {
        for (int y = 0; y < bitmap.height(); ++y) {
            for (int x = 0; x < bitmap.width(); ++x)
                bitmap.set_pixel(x, y, color);
        }
    };
    for (auto [format, alpha_type] : {
             PixelLayout { Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied },
             PixelLayout { Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Unpremultiplied },
             PixelLayout { Gfx::BitmapFormat::BGRx8888, Gfx::AlphaType::Premultiplied },
             PixelLayout { Gfx::BitmapFormat::RGBA8888, Gfx::AlphaType::Premultiplied },
             PixelLayout { Gfx::BitmapFormat::RGBA8888, Gfx::AlphaType::Unpremultiplied },
             PixelLayout { Gfx::BitmapFormat::RGBx8888, Gfx::AlphaType::Premultiplied },
         }) {
        for (auto alpha : { 0x80, 0xff }) {
            auto bitmap = MUST(Gfx::Bitmap::create_shareable(format, alpha_type, { 48, 48 }));
            fill(*bitmap, Gfx::Color(0x40, 0x40, 0x40, alpha));
            auto icon = icon_of_extension_action({ .icon = bitmap->to_shareable_bitmap() });
            auto before = icon.pixmap(QSize { 48, 48 }, 1.0).toImage().copy();
            EXPECT(!before.isNull());

            fill(*bitmap, Gfx::Color::Red);
            EXPECT(icon.pixmap(QSize { 48, 48 }, 1.0).toImage() == before);
        }
    }
}

TEST_CASE(extension_side_panel_header_uses_the_selected_tabs_sidebar_action)
{
    auto& window = Application::the().new_window({ URL::about_blank(), URL::about_blank() });
    window.activate_tab(0);
    auto bitmap = MUST(Gfx::Bitmap::create_shareable(Gfx::BitmapFormat::RGBA8888, Gfx::AlphaType::Unpremultiplied, { 1, 1 }));
    bitmap->set_pixel(0, 0, Gfx::Color::Red);
    Hub::ExtensionAction button { .extension_id = "example"_string, .state = { .title = "Button"_string } };
    Hub::ExtensionAction sidebar {
        .extension_id = "example"_string,
        .state = { .title = "Default"_string },
        .is_sidebar = true,
    };
    sidebar.tabs.append({ .tab_id = window.view().view_id(), .state = { .title = "<b>Books</b>"_string, .icon = bitmap->to_shareable_bitmap() } });
    set_extension_actions({ button, sidebar }, true);
    auto& panel = window.open_extension_side_panel({}, "example"_string);
    auto* title = panel.findChild<QLabel*>();
    VERIFY(title);
    auto* icon = title->parentWidget()->findChild<QToolButton*>();
    VERIFY(icon);
    EXPECT(title->text() == "<b>Books</b>");
    EXPECT(title->textFormat() == Qt::PlainText);
    EXPECT(!icon->icon().isNull());

    window.activate_tab(1);
    EXPECT(title->text() == "Default");
    EXPECT(icon->icon().isNull());
    sidebar.is_sidebar = false;
    sidebar.state.title = "Updated"_string;
    set_extension_actions({ sidebar }, true);
    window.update_extension_side_panel_header();
    EXPECT(title->text() == "Updated");
    window.close_extension_side_panel(panel);
    set_extension_actions({}, false);
}

TEST_CASE(hub_applies_commands_before_answering_queries_for_the_same_view)
{
    BrowserWindow window({ URL::about_blank() });
    auto& hub = HubConnection::the();
    auto id = window.view().view_id();
    VERIFY(id != 0);

    hub.async_view_set_viewport(id, { 960, 720 }, 1.5);
    auto page = hub.view_page_description(id);
    EXPECT_EQ(page.device_pixel_ratio(), 1.5);
    EXPECT_EQ(page.viewport_size(), Gfx::IntSize(640, 480));

    auto initial_zoom = hub.view_description(id).zoom_level;
    hub.async_view_zoom_in(id);
    EXPECT(hub.view_description(id).zoom_level > initial_zoom);
    hub.async_view_reset_zoom(id);
    EXPECT_EQ(hub.view_description(id).zoom_level, initial_zoom);
}

TEST_CASE(hub_answers_history_queries_relative_to_the_current_step)
{
    Test::PageServer server { [](StringView path) {
        if (path == "/history"sv)
            return Test::PageResponse { .body = "<script>history.pushState(null, '', '#second')</script>"sv };
        return Test::PageResponse {};
    } };
    BrowserWindow window({ URL::about_blank() });
    window.view().load(server.url("127.0.0.1"sv, "/history"sv));
    auto& hub = HubConnection::the();
    auto id = window.view().view_id();
    EXPECT(QTest::qWaitFor([&] { return window.view().url().fragment() == "second"sv && window.view().can_navigate_back(); }));

    auto current = hub.view_history_step_at_delta(id, 0);
    auto previous = hub.view_history_step_at_delta(id, -1);
    EXPECT(current.has_value());
    EXPECT(previous.has_value());
    EXPECT_NE(current, previous);
    EXPECT(!hub.view_history_step_at_delta(id, 1).has_value());
    EXPECT(!hub.view_history_step_at_delta(id, NumericLimits<i32>::min()).has_value());
    EXPECT(!hub.view_history_step_at_delta(id, NumericLimits<i32>::max()).has_value());
    EXPECT(!hub.view_keep_state_for_discarding(id).has_value());

    hub.async_view_traverse_the_history_by_delta(id, -1);
    EXPECT(QTest::qWaitFor([&] { return window.view().can_navigate_forward(); }));
    EXPECT_EQ(hub.view_history_step_at_delta(id, 0), previous);
    EXPECT_EQ(hub.view_history_step_at_delta(id, 1), current);
    EXPECT(hub.view_session_history_traversal_items(id, 0).is_empty());
}

TEST_CASE(hub_stops_routing_when_the_browsing_context_closes)
{
    struct InputData final : Web::BrowserInputData {
        explicit InputData(u32& release_count)
            : m_release_count(release_count)
        {
        }
        virtual ~InputData() override { ++m_release_count; }

        u32& m_release_count;
    };

    u32 released_inputs = 0;
    bool closed = false;
    BrowserWindow window({ URL::about_blank() });
    auto& hub = HubConnection::the();
    auto id = window.view().view_id();
    EXPECT(hub.view_session_history_snapshot(id).has_value());

    // NB: Hold the UI view open to test messages that race the UI's destroy_view.
    window.view().on_close = [&] { closed = true; };
    hub.async_view_request_close(id);
    EXPECT(QTest::qWaitFor([&] { return closed; }));

    EXPECT(!hub.view_session_history_snapshot(id).has_value());
    EXPECT(!hub.view_history_step_at_delta(id, 0).has_value());

    // The Hub must release the UI's input data even when it can't deliver the event.
    window.view().enqueue_input_event(Web::KeyEvent {
        .type = Web::KeyEvent::Type::KeyDown,
        .browser_data = make<InputData>(released_inputs),
    });
    window.view().enqueue_input_event(Web::MouseEvent {
        .type = Web::MouseEvent::Type::MouseMove,
        .position = {},
        .screen_position = {},
        .browser_data = make<InputData>(released_inputs),
    });
    window.view().enqueue_input_event(Web::DragEvent {
        .type = Web::DragEvent::Type::DragStart,
        .position = {},
        .screen_position = {},
        .files = {},
        .browser_data = make<InputData>(released_inputs),
    });
    EXPECT_EQ(released_inputs, 0u);

    // The preflight reply follows the releases on the same connection.
    auto answer = Core::Promise<bool>::construct();
    window.view().request_close_preflight([answer](bool may_close) { answer->resolve(may_close); });
    EXPECT(QTest::qWaitFor([&] { return answer->is_resolved(); }));
    if (answer->is_resolved())
        EXPECT(MUST(answer->await()));
    EXPECT_EQ(released_inputs, 3u);
}

TEST_CASE(hub_ignores_late_commands_and_answers_queries_for_a_closed_view)
{
    auto& hub = HubConnection::the();
    u64 id;
    {
        BrowserWindow window({ URL::about_blank() });
        id = window.view().view_id();
        VERIFY(id != 0);
        EXPECT(hub.view_session_history_snapshot(id).has_value());
    }

    hub.async_view_set_viewport(id, { 800, 600 }, 1.0);
    hub.async_view_zoom_in(id);
    hub.async_destroy_view(id);
    hub.async_pip_did_resize(id, { 320, 240 });
    hub.async_pip_did_close(id, false);
    hub.async_view_set_page_host(id, {});
    auto state = hub.view_description(id);
    EXPECT_EQ(state.url, URL::about_blank());
    EXPECT_EQ(state.displayed_url, URL::about_blank());
    EXPECT_EQ(state.zoom_level, 1.0);
    auto page = hub.view_page_description(id);
    EXPECT_EQ(page.url(), URL::about_blank());
    EXPECT(page.viewport_size().is_empty());
    EXPECT(hub.extension_button_menu_items(id, "missing"_string).is_empty());
    EXPECT(!hub.view_session_history_snapshot(id).has_value());
    EXPECT(!hub.view_needs_beforeunload_check(id));
    EXPECT(!hub.view_history_step_at_delta(id, 0).has_value());
    EXPECT(!hub.view_keep_state_for_discarding(id).has_value());
}

TEST_CASE(hub_rejects_unknown_suggestion_engines_and_unrelated_report_destinations)
{
    auto& hub = HubConnection::the();
    size_t errors = 0;
    auto expect_error = [&] {
        return [&](HubConnection::RequestResponse response) {
            EXPECT(response.had_network_error);
            EXPECT(!response.response_code.has_value());
            EXPECT(response.headers.is_empty());
            EXPECT(response.body.is_empty());
            ++errors;
        };
    };
    auto suggestions_id = hub.fetch_search_suggestions("Unknown search engine"_string, "test"_string, WebView::IsPrivate::Yes, expect_error());
    auto report_id = hub.post_report(URL::about_blank(), {}, {}, expect_error());
    EXPECT(QTest::qWaitFor([&] { return errors == 2; }));
    hub.stop_request(suggestions_id);
    hub.stop_request(report_id);
}

TEST_CASE(hub_forwards_only_the_suggestions_content_type_and_cancels_stopped_requests)
{
    bool holding_request = false;
    Test::PageServer server { [&](StringView path) {
        if (path == "/suggest?q=hold"sv) {
            holding_request = true;
            return Test::PageResponse { .hold = true };
        }
        EXPECT_EQ(path, "/suggest?q=a%20b"sv);
        return Test::PageResponse { .content_type = "application/json"sv, .headers = "Retry-After: 30\r\n"sv, .body = "[]"sv };
    } };
    auto url = MUST(String::formatted("{}?q=%s", server.url("127.0.0.1"sv, "/suggest"sv)));
    WebView::SearchEngine engine { "Local suggestions"_string, url, url };
    Application::settings().add_custom_search_engine(engine);

    auto& hub = HubConnection::the();
    auto held_id = hub.fetch_search_suggestions(engine.name, "hold"_string, WebView::IsPrivate::No, [](auto) { FAIL("Cancelled request received a response"); });
    EXPECT(QTest::qWaitFor([&] { return holding_request; }));
    hub.stop_request(held_id);
    EXPECT(QTest::qWaitFor([&] { return server.held_requests_were_cancelled(); }));

    bool received = false;
    auto id = hub.fetch_search_suggestions(engine.name, "a b"_string, WebView::IsPrivate::No, [&](auto response) {
        EXPECT(!response.had_network_error);
        EXPECT_EQ(response.response_code, 200u);
        EXPECT_EQ(response.headers.size(), 1u);
        if (!response.headers.is_empty()) {
            EXPECT_EQ(response.headers.first().name, "Content-Type"sv);
            EXPECT_EQ(response.headers.first().value, "application/json"sv);
        }
        EXPECT_EQ(response.body, "[]"sv);
        received = true;
    });
    EXPECT(QTest::qWaitFor([&] { return received; }));
    hub.stop_request(id);
    Application::settings().remove_custom_search_engine(engine);
}

static QFileDialog* show_open_file_picker(Tab& tab)
{
    bool returned = false;
    // Lets the test fail, rather than hang, if the picker runs an event loop of its own.
    QTimer::singleShot(0, &tab, [&returned] {
        if (auto* dialog = QApplication::activeModalWidget(); dialog && !returned)
            dialog->close();
    });
    tab.open_file();
    returned = true;
    QApplication::processEvents();
    auto* picker = tab.findChild<QFileDialog*>();
    VERIFY(picker && QTest::qWaitForWindowExposed(picker));
    return picker;
}

TEST_CASE(closing_a_tab_closes_its_open_file_picker)
{
    auto& window = Application::the().new_window({ URL::about_blank(), URL::about_blank() });
    ScopeGuard cleanup = [&] { window.deleteLater(); };
    QPointer tab = window.current_tab();
    QPointer picker = show_open_file_picker(*tab);
    tab->request_close();
    EXPECT(QTest::qWaitFor([&] { return !tab && picker && !picker->isVisible(); }));
}

// Runs the callback once Qt's file dialog asks the user something, which it does from an event loop of its own.
static void when_file_picker_asks(QFileDialog& picker, Function<void()> callback)
{
    auto* timer = new QTimer(qApp);
    QObject::connect(timer, &QTimer::timeout, [timer, picker = QPointer { &picker }, callback = AK::move(callback)] {
        if (picker && !picker->findChild<QMessageBox*>())
            return;
        timer->stop();
        timer->deleteLater();
        if (picker)
            callback();
    });
    timer->start(10);
}

static void enter_missing_file(QFileDialog& picker)
{
    picker.findChild<QLineEdit*>()->setText("missing");
    static_cast<QDialog&>(picker).accept();
}

TEST_CASE(a_file_picker_that_the_user_did_not_answer_outlives_every_event_loop)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    ScopeGuard cleanup = [window = QPointer { &window }] { delete window.data(); };
    QPointer picker = show_open_file_picker(*window.current_tab());
    auto times_finished = 0;
    QObject::connect(picker, &QDialog::finished, qApp, [&] {
        ++times_finished;
        QApplication::processEvents();
        EXPECT(picker);
    });
    picker->close();
    VERIFY(picker);
    static_cast<QDialog&>(*picker).done(QDialog::Accepted);
    EXPECT_EQ(times_finished, 1);

    QTimer::singleShot(0, [] { });
    QApplication::processEvents();
    QApplication::sendPostedEvents(nullptr, QEvent::DeferredDelete);
    EXPECT(picker && !picker->isVisible());
    FileDialog::destroy_all();
    EXPECT(!picker);
}

TEST_CASE(closing_a_tab_ends_a_file_picker_that_asks_something)
{
    Test::TemporaryDirectory directory { "TestBrowserUI"sv };
    auto path = directory.path().append("kept.html"sv).string();
    MUST(MUST(Core::File::open(path, Core::File::OpenMode::Write))->write_until_depleted("kept"sv));

    auto& window = Application::the().new_window({ URL::about_blank(), URL::about_blank(), URL::about_blank() });
    ScopeGuard cleanup = [window = QPointer { &window }] { delete window.data(); };

    for (bool deletes_file : { false, true }) {
        QPointer tab = window.current_tab();
        QPointer picker = show_open_file_picker(*tab);
        bool asked = false;
        when_file_picker_asks(*picker, [&] {
            asked = true;
            tab->request_close();
        });
        if (deletes_file) {
            picker->setDirectory(qstring_from_ak_string(directory.path().string()));
            auto* files = picker->findChild<QListView*>("listView");
            VERIFY(files && QTest::qWaitFor([&] { return files->model()->rowCount(files->rootIndex()) == 1; }));
            files->setCurrentIndex(files->model()->index(0, 0, files->rootIndex()));
            auto* delete_file = picker->findChild<QAction*>("qt_delete_action");
            VERIFY(delete_file);
            delete_file->setEnabled(true);
            delete_file->trigger();
        } else {
            enter_missing_file(*picker);
        }
        EXPECT(asked);
        EXPECT(QTest::qWaitFor([&] { return !tab && picker && !picker->isVisible(); }));
    }
    EXPECT(FileSystem::exists(path));
}

TEST_CASE(a_page_that_withdraws_its_file_picker_ends_the_question_of_the_picker)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    ScopeGuard cleanup = [window = QPointer { &window }] { delete window.data(); };
    auto& view = window.view();
    view.on_request_file_picker(1, Web::HTML::FileFilter {}, Web::HTML::AllowMultipleFiles::No);
    QPointer picker = view.findChild<QFileDialog*>();
    VERIFY(picker && QTest::qWaitForWindowExposed(picker));

    bool asked = false;
    when_file_picker_asks(*picker, [&] {
        asked = true;
        view.on_withdraw_file_picker();
    });
    enter_missing_file(*picker);
    EXPECT(asked);
    EXPECT(QTest::qWaitFor([&] { return picker && !picker->isVisible(); }));
}

TEST_CASE(closing_a_window_closes_the_question_about_its_downloads)
{
    QPointer window = new QWidget;
    window->show();
    QPointer question = new QMessageBox(window);
    close_dialog_with_parent(*question);
    question->addButton("Quit", QMessageBox::DestructiveRole);
    auto* cancel = question->addButton(QMessageBox::Cancel);
    QTimer::singleShot(0, window, &QObject::deleteLater);
    question->exec();
    VERIFY(question);
    EXPECT(!window && question->clickedButton() == cancel);
    delete question;
}

TEST_CASE(open_file_loads_the_chosen_file)
{
    Test::TemporaryDirectory directory { "TestBrowserUI"sv };
    auto path = directory.path().append("page.html"sv).string();
    auto file = TRY_OR_FAIL(Core::File::open(path, Core::File::OpenMode::Write));
    TRY_OR_FAIL(file->write_until_depleted("<title>Chosen</title>"sv));
    file->close();

    auto& window = Application::the().new_window({ URL::about_blank() });
    ScopeGuard cleanup = [&] { window.deleteLater(); };
    auto* tab = window.current_tab();
    QPointer canceled_picker = show_open_file_picker(*tab);
    canceled_picker->reject();
    VERIFY(QTest::qWaitFor([&] { return !canceled_picker; }));
    EXPECT_EQ(tab->view().url(), URL::about_blank());

    QPointer picker = show_open_file_picker(*tab);
    picker->setFocus();
    picker->selectFile(qstring_from_ak_string(path));
    static_cast<QDialog&>(*picker).accept();
    EXPECT(QTest::qWaitFor([&] { return tab->view().title() == "Chosen"_utf16; }));
    EXPECT(QTest::qWaitFor([&] { return !picker; }));
}

static auto delete_after_test(BrowserWindow& window)
{
    return ScopeGuard([window = QPointer { &window }] { delete window.data(); });
}

static constexpr auto page_that_asks_in_fullscreen = R"~~~(
    <!doctype html>
    <link rel="icon" href="data:,">
    <title>window</title>
    <input type="file">
    <script>
        const questions = {
            "/alert": () => alert(),
            "/confirm": () => confirm(),
            "/prompt": () => prompt(),
            "/file": () => document.querySelector("input").click(),
            "/popup": () => open("about:blank", "", "width=200,height=200"),
            "/none": () => {},
        };
        addEventListener("fullscreenchange", () => document.title = document.fullscreenElement ? "fullscreen" : "window");
        addEventListener("keydown", () => {
            if (document.fullscreenElement)
                questions[location.pathname]();
            else
                document.documentElement.requestFullscreen().catch(() => document.title = "refused");
        });
    </script>
)~~~"sv;

static BrowserWindow& new_window_with_fullscreen_page(Test::PageServer const& server, StringView path)
{
    auto& window = Application::the().new_window({ server.url("127.0.0.1"sv, path) });
    VERIFY(QTest::qWaitFor([&] { return window.view().title() == "window"_utf16; }));
    press_key_in_page(window);
    VERIFY(QTest::qWaitFor([&] { return window.view().title() == "fullscreen"_utf16; }));
    EXPECT(window.isFullScreen());
    return window;
}

TEST_CASE(a_page_leaves_fullscreen_when_it_asks_the_user_something)
{
    Test::PageServer server { [](StringView) { return Test::PageResponse { .body = page_that_asks_in_fullscreen }; } };

    for (auto path : { "/alert"sv, "/confirm"sv, "/prompt"sv }) {
        auto& window = new_window_with_fullscreen_page(server, path);
        auto cleanup = delete_after_test(window);
        press_key_in_page(window);
        auto& dialog = dialog_of_page(window);
        VERIFY(QTest::qWaitFor([&] { return dialog.is_open(); }));
        EXPECT(!window.isFullScreen());
        dialog.dismiss();
        EXPECT(QTest::qWaitFor([&] { return window.view().title() == "window"_utf16; }));
    }

    {
        auto& window = new_window_with_fullscreen_page(server, "/file"sv);
        auto cleanup = delete_after_test(window);
        press_key_in_page(window);
        VERIFY(QTest::qWaitFor([&] { return window.findChild<QFileDialog*>(); }));
        EXPECT(!window.isFullScreen());
        window.findChild<QFileDialog*>()->reject();
        EXPECT(QTest::qWaitFor([&] { return window.view().title() == "window"_utf16; }));
    }
}

TEST_CASE(a_page_leaves_fullscreen_for_the_paste_button_and_stays_out_of_it)
{
    Test::PageServer server { [](StringView) { return Test::PageResponse { .body = page_that_asks_in_fullscreen }; } };
    auto& window = new_window_with_fullscreen_page(server, "/none"sv);
    auto cleanup = delete_after_test(window);
    auto paste_popover = [&] {
        PastePopover* popover = nullptr;
        for (auto* widget : window.view().findChildren<QWidget*>()) {
            if (auto* candidate = as_if<PastePopover>(widget); candidate && candidate->isVisible())
                popover = candidate;
        }
        return popover;
    };

    // In test mode, the Hub answers a paste question on its own, so the test asks the window what the Hub would.
    window.view().on_request_paste_confirmation([](bool) { });
    VERIFY(paste_popover());
    EXPECT(!window.isFullScreen());
    VERIFY(QTest::qWaitFor([&] { return window.view().title() == "window"_utf16; }));

    press_key_in_page(window);
    EXPECT(QTest::qWaitFor([&] { return window.view().title() == "refused"_utf16; }));
    EXPECT(!window.isFullScreen());

    VERIFY(paste_popover());
    paste_popover()->close_immediately();
    press_key_in_page(window);
    EXPECT(QTest::qWaitFor([&] { return window.view().title() == "fullscreen"_utf16; }));
}

TEST_CASE(a_page_leaves_fullscreen_while_the_system_asks_the_user_something)
{
    Test::PageServer server { [](StringView) { return Test::PageResponse { .body = page_that_asks_in_fullscreen }; } };
    auto& window = new_window_with_fullscreen_page(server, "/none"sv);
    auto cleanup = delete_after_test(window);

    Optional<SystemPrompt> prompt;
    prompt.emplace();
    EXPECT(!window.isFullScreen());
    VERIFY(QTest::qWaitFor([&] { return window.view().title() == "window"_utf16; }));
    press_key_in_page(window);
    EXPECT(QTest::qWaitFor([&] { return window.view().title() == "refused"_utf16; }));

    prompt.clear();
    press_key_in_page(window);
    EXPECT(QTest::qWaitFor([&] { return window.view().title() == "fullscreen"_utf16; }));
}

TEST_CASE(a_page_leaves_fullscreen_for_every_dialog_but_that_of_its_own_input)
{
    Test::PageServer server { [](StringView) { return Test::PageResponse { .body = page_that_asks_in_fullscreen }; } };
    auto& window = new_window_with_fullscreen_page(server, "/none"sv);
    auto cleanup = delete_after_test(window);
    auto& other_view = window.create_new_tab(Web::HTML::ActivateTab::No, BrowserWindow::TabLocation::end()).view();

    // The dialog that a page opens from its own controls is no question of the browser.
    window.view().on_request_color_picker(1, Color::Black);
    QPointer own_dialog = window.view().findChild<QColorDialog*>();
    VERIFY(own_dialog);
    EXPECT(window.isFullScreen());
    own_dialog->reject();
    VERIFY(QTest::qWaitFor([&] { return !own_dialog; }));

    auto expect_no_fullscreen_until_closed = [&](QDialog& dialog) {
        EXPECT(!window.isFullScreen());
        VERIFY(QTest::qWaitFor([&] { return window.view().title() == "window"_utf16; }));
        press_key_in_page(window);
        EXPECT(QTest::qWaitFor([&] { return window.view().title() == "refused"_utf16; }));
        dialog.reject();
        press_key_in_page(window);
        VERIFY(QTest::qWaitFor([&] { return window.view().title() == "fullscreen"_utf16; }));
    };

    other_view.on_request_color_picker(1, Color::Black);
    auto* dialog_of_other_tab = other_view.findChild<QColorDialog*>();
    VERIFY(dialog_of_other_tab);
    expect_no_fullscreen_until_closed(*dialog_of_other_tab);

    QDialog dialog_without_window;
    dialog_without_window.open();
    expect_no_fullscreen_until_closed(dialog_without_window);
}

TEST_CASE(a_page_leaves_fullscreen_when_it_opens_a_popup_window)
{
    Test::PageServer server { [](StringView) { return Test::PageResponse { .body = page_that_asks_in_fullscreen }; } };
    auto& window = new_window_with_fullscreen_page(server, "/popup"sv);
    auto cleanup = delete_after_test(window);
    auto windows_before = QApplication::topLevelWidgets();
    press_key_in_page(window);
    EXPECT(QTest::qWaitFor([&] { return window.view().title() == "window"_utf16; }));
    EXPECT(!window.isFullScreen());

    BrowserWindow* popup = nullptr;
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (!windows_before.contains(widget) && is<BrowserWindow>(widget))
            popup = as<BrowserWindow>(widget);
    }
    EXPECT(popup);
    delete popup;
}
