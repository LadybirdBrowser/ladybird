/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "../../LibWebView/PageServer.h"
#include "BrowserTest.h"
#include <AK/AnyOf.h>
#include <AK/Atomic.h>
#include <AK/ScopeGuard.h>
#include <AK/TemporaryChange.h>
#include <Hub/LaunchArguments.h>
#include <LibCore/File.h>
#include <LibCore/Process.h>
#include <LibCore/Promise.h>
#include <LibFileSystem/FileSystem.h>
#include <LibGfx/Bitmap.h>
#include <LibIPC/ThreadSafeMessagePoster.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibURL/InternalURLs.h>
#include <LibURL/Parser.h>
#include <LibURL/URL.h>
#include <LibWebView/BrowserProcess.h>
#include <Tests/LibWebView/PageServer.h>
#include <UI/Qt/Application.h>
#include <UI/Qt/BackgroundTabLoader.h>
#include <UI/Qt/Bookmarks.h>
#include <UI/Qt/BrowserWindow.h>
#include <UI/Qt/ChromeLayout.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/ContextMenus.h>
#include <UI/Qt/DevToolsPane.h>
#include <UI/Qt/DialogLifetime.h>
#include <UI/Qt/ExtensionInstall.h>
#include <UI/Qt/ExtensionPopover.h>
#include <UI/Qt/ExtensionSidePanel.h>
#include <UI/Qt/ExtensionWindow.h>
#include <UI/Qt/HubConnection.h>
#include <UI/Qt/Icon.h>
#include <UI/Qt/JavaScriptDialog.h>
#include <UI/Qt/LadybirdButton.h>
#include <UI/Qt/Menu.h>
#include <UI/Qt/PermissionPromptPopover.h>
#include <UI/Qt/Popover.h>
#include <UI/Qt/RemoteDownloads.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/SystemAppearance.h>
#include <UI/Qt/SystemPrompt.h>
#include <UI/Qt/Tab.h>
#include <UI/Qt/Theme.h>
#include <UI/Qt/VerticalTextCursor.h>
#include <UI/Qt/WebContentView.h>
#include <UI/Qt/WebUIPage.h>
#include <UI/Qt/WindowControlButton.h>

#include <QAbstractAnimation>
#include <QAction>
#include <QBitmap>
#include <QCheckBox>
#include <QColorDialog>
#include <QContextMenuEvent>
#include <QCursor>
#include <QDeadlineTimer>
#include <QDialog>
#include <QDialogButtonBox>
#include <QDir>
#include <QEnterEvent>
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
#include <QMimeData>
#include <QMouseEvent>
#include <QMoveEvent>
#include <QPainter>
#include <QPointer>
#include <QProcess>
#include <QPushButton>
#include <QRegion>
#include <QResizeEvent>
#include <QScreen>
#include <QScrollArea>
#include <QScrollBar>
#include <QShortcut>
#include <QStyle>
#include <QTimer>
#include <QToolButton>
#include <QWheelEvent>
#include <QWindow>
#include <QtCore/qtestsupport_core.h>
#include <QtGui/qtestsupport_gui.h>
#include <QtWidgets/qtestsupport_widgets.h>

using namespace Ladybird;

static void load_html(WebContentView& view, StringView html)
{
    view.load(URL::create_with_data("text/html;charset=utf-8"sv, html));
}

#if defined(AK_OS_MACOS)
void qt_set_sequence_auto_mnemonic(bool);
#endif

ErrorOr<int> ladybird_main(Main::Arguments arguments)
{
    auto extension_path = ak_string_from_qstring(QFileInfo(__FILE__).dir().absoluteFilePath("Extensions/slow-popup"));
    auto dialog_path = ak_string_from_qstring(QFileInfo(__FILE__).dir().absoluteFilePath("Extensions/dialog-popup"));
    auto large_popup_path = ak_string_from_qstring(QFileInfo(__FILE__).dir().absoluteFilePath("Extensions/large-popup"));
    auto new_tab_path = ak_string_from_qstring(QFileInfo(__FILE__).dir().absoluteFilePath("Extensions/new-tab"));
    auto commands_path = ak_string_from_qstring(QFileInfo(__FILE__).dir().absoluteFilePath("Extensions/shortcuts"));
    // The first "--" is the value of an option. Only the second separates the URLs from the options.
    Array argument_strings {
        arguments.strings[0],
        "--test-mode"sv,
        "--load-extension"sv,
        extension_path.bytes_as_string_view(),
        "--load-extension"sv,
        commands_path.bytes_as_string_view(),
        "--load-extension"sv,
        dialog_path.bytes_as_string_view(),
        "--load-extension"sv,
        large_popup_path.bytes_as_string_view(),
        "--load-extension"sv,
        new_tab_path.bytes_as_string_view(),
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

TEST_CASE(hub_launch_recognizes_options_that_only_print_information)
{
    EXPECT(Hub::LaunchArguments::inspect(Array { "--version"sv }).prints_information);
    EXPECT(Hub::LaunchArguments::inspect(Array { "--help"sv }).prints_information);
    EXPECT(!Hub::LaunchArguments::inspect(Array { "about:blank"sv }).prints_information);
    EXPECT(!Hub::LaunchArguments::inspect(Array { "--profile"sv, "--version"sv }).prints_information);
    EXPECT(!Hub::LaunchArguments::inspect(Array { "--"sv, "--help"sv }).prints_information);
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

TEST_CASE(resize_cursor_after_releasing_the_right_button)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    window.setGeometry(20, 20, 650, 500);
    if constexpr (use_native_macos_window_controls())
        window.view().setAttribute(Qt::WA_TransparentForMouseEvents);
    VERIFY(QTest::qWaitFor([&] { return window.isActiveWindow(); }));
    auto edge = window.mapToGlobal(QPoint(1, window.height() / 2));
    QCursor::setPos(edge);
    VERIFY(QTest::qWaitFor([&] { return window.underMouse(); }));
    QtGuiTest::synthesizeMouseEvent(edge, Qt::RightButton, Qt::RightButton, QEvent::MouseButtonPress, Qt::NoModifier);
    edge.ry() += 10;
    QtGuiTest::synthesizeMouseEvent(edge, Qt::RightButton, Qt::NoButton, QEvent::MouseMove, Qt::NoModifier);
    EXPECT_EQ(QApplication::mouseButtons(), Qt::RightButton);
    QtGuiTest::synthesizeMouseEvent(edge, Qt::NoButton, Qt::RightButton, QEvent::MouseButtonRelease, Qt::NoModifier);
    auto* cursor = QApplication::overrideCursor();
    if constexpr (use_native_macos_window_controls())
        EXPECT(!cursor);
    else
        EXPECT(cursor && cursor->shape() == Qt::SizeHorCursor);

    QCursor::setPos(window.mapToGlobal(window.rect().center()));
    window.hide();
}

TEST_CASE(resize_cursor_on_reactivation_with_a_stationary_pointer)
{
    auto& other = Application::the().new_window({ URL::about_blank() });
    other.move(800, 20);
    auto& window = Application::the().new_window({ URL::about_blank() });
    window.setGeometry(20, 20, 650, 500);
    VERIFY(QTest::qWaitFor([&] { return window.isActiveWindow(); }));
    auto edge = window.mapToGlobal(QPoint(1, window.height() / 2));
    QCursor::setPos(edge);
    VERIFY(QTest::qWaitFor([&] { return window.underMouse(); }));

    other.activateWindow();
    VERIFY(QTest::qWaitFor([&] { return other.isActiveWindow(); }));
    EXPECT(!QApplication::overrideCursor());
    window.activateWindow();
    VERIFY(QTest::qWaitFor([&] { return window.isActiveWindow(); }));
    QTest::qWait(100);
    EXPECT_EQ(QCursor::pos(), edge);
    auto* cursor = QApplication::overrideCursor();
    if constexpr (use_native_macos_window_controls())
        EXPECT(!cursor);
    else
        EXPECT(cursor && cursor->shape() == Qt::SizeHorCursor);

    QCursor::setPos(window.mapToGlobal(window.rect().center()));
    window.hide();
    other.hide();
}

#if !defined(AK_OS_MACOS)
// A window checks its resize cursor against the real pointer shortly after it's activated. A test that only sends
// synthetic pointer events keeps the real pointer off its windows, so that the check can't clear the cursor.
static void move_real_pointer_off_windows()
{
    QCursor::setPos(-1000, -1000);
}

static void move_pointer(QWidget& widget, QPoint position)
{
    QMouseEvent move(QEvent::MouseMove, position, widget.mapToGlobal(position), Qt::NoButton, Qt::NoButton, Qt::NoModifier);
    QApplication::sendEvent(&widget, &move);
    QCoreApplication::processEvents();
}

static void expect_override_cursor(Qt::CursorShape shape)
{
    auto* cursor = QApplication::overrideCursor();
    EXPECT(cursor && cursor->shape() == shape);
}

TEST_CASE(resize_cursor_follows_the_pointer_between_windows)
{
    move_real_pointer_off_windows();
    auto& first = Application::the().new_window({ URL::about_blank() });
    auto& second = Application::the().new_window({ URL::about_blank() });
    first.setMouseTracking(true);
    second.setMouseTracking(true);
    QTest::qWait(100);
    QPoint right { first.width() - 1, first.height() / 2 };
    QPoint left { 1, second.height() / 2 };
    auto& view = second.view();
    auto center = view.rect().center();

    move_pointer(first, right);
    expect_override_cursor(Qt::SizeHorCursor);
    QEnterEvent enter(center, view.mapTo(&second, center), view.mapToGlobal(center));
    QApplication::sendEvent(&view, &enter);
    QCoreApplication::processEvents();
    EXPECT(!QApplication::overrideCursor());

    move_pointer(first, right);
    move_pointer(second, left);
    expect_override_cursor(Qt::SizeHorCursor);
    move_pointer(view, center);
    EXPECT(!QApplication::overrideCursor());

    first.hide();
    second.hide();
}

TEST_CASE(resize_cursor_clears_on_leave_and_stays_clear_after_deactivation)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    window.setGeometry(20, 20, 650, 500);
    window.setMouseTracking(true);
    QTest::qWait(100);
    QPoint edge { window.width() - 1, window.height() / 2 };
    QCursor::setPos(window.mapToGlobal(edge));
    move_pointer(window, edge);
    expect_override_cursor(Qt::SizeHorCursor);
    QEvent leave(QEvent::Leave);
    QApplication::sendEvent(&window, &leave);
    QCoreApplication::processEvents();
    EXPECT_EQ(window.mapFromGlobal(QCursor::pos()), edge);
    EXPECT(!QApplication::overrideCursor());

    auto& other = Application::the().new_window({ URL::about_blank() });
    other.move(800, 20);
    VERIFY(QTest::qWaitFor([&] { return !window.isActiveWindow(); }));
    QEvent activate(QEvent::WindowActivate);
    QEvent deactivate(QEvent::WindowDeactivate);
    QApplication::sendEvent(&window, &activate);
    QApplication::sendEvent(&window, &deactivate);
    QTest::qWait(100);
    EXPECT(!QApplication::overrideCursor());
    QCursor::setPos(other.mapToGlobal(other.rect().center()));
    other.hide();
    window.hide();
}

TEST_CASE(resize_cursor_on_window_edges_and_controls)
{
    move_real_pointer_off_windows();
    auto& window = Application::the().new_window({ URL::about_blank() });
    window.setMouseTracking(true);
    QTest::qWait(100);
    auto rect = window.rect();
    auto center = rect.center();
    move_pointer(window, { center.x(), rect.top() });
    expect_override_cursor(Qt::SizeVerCursor);
    move_pointer(window, { center.x(), rect.bottom() });
    expect_override_cursor(Qt::SizeVerCursor);
    for (auto corner : { rect.topLeft(), rect.bottomRight() }) {
        move_pointer(window, corner);
        expect_override_cursor(Qt::SizeFDiagCursor);
    }
    for (auto corner : { rect.topRight(), rect.bottomLeft() }) {
        move_pointer(window, corner);
        expect_override_cursor(Qt::SizeBDiagCursor);
    }

    WindowControlButton button(ControlButton::Close, {}, { 16, 16 }, { 40, 32 }, &window);
    button.move(window.width() - button.width(), 0);
    move_pointer(button, button.rect().center());
    EXPECT(!QApplication::overrideCursor());
    move_pointer(button, { button.width() - 1, button.height() / 2 });
    expect_override_cursor(Qt::SizeHorCursor);

    window.showMaximized();
    move_pointer(window, { 1, center.y() });
    EXPECT(!QApplication::overrideCursor());
    window.showFullScreen();
    move_pointer(window, { 1, center.y() });
    EXPECT(!QApplication::overrideCursor());
    window.showNormal();
    auto decorations = WebView::ConfigVariableID::UseClientSideWindowDecorations;
    Application::settings().set_config_variable(decorations, false);
    move_pointer(window, { 1, center.y() });
    EXPECT(!QApplication::overrideCursor());
    Application::settings().set_config_variable(decorations, true);
    window.hide();
}

TEST_CASE(resize_cursor_yields_to_grabs_and_drag_cursors)
{
    move_real_pointer_off_windows();
    auto& window = Application::the().new_window({ URL::about_blank() });
    window.setMouseTracking(true);
    QTest::qWait(100);
    QPoint edge { window.width() - 1, window.height() / 2 };
    QWidget drag_region(&window);
    drag_region.setProperty(WINDOW_DRAG_REGION_PROPERTY, true);
    drag_region.move(window.rect().center());
    for (auto* target : { static_cast<QWidget*>(&window), &drag_region }) {
        move_pointer(window, edge);
        expect_override_cursor(Qt::SizeHorCursor);
        auto position = target == &window ? edge : drag_region.rect().center();
        QMouseEvent press(QEvent::MouseButtonPress, position, target->mapToGlobal(position), Qt::LeftButton, Qt::LeftButton, Qt::NoModifier);
        QApplication::sendEvent(target, &press);
        QCoreApplication::processEvents();
        EXPECT(!QApplication::overrideCursor());
    }

    move_pointer(window, edge);
    expect_override_cursor(Qt::SizeHorCursor);
    QWidget popup(&window, Qt::Popup);
    popup.show();
    QCoreApplication::processEvents();
    EXPECT(!QApplication::overrideCursor());
    popup.hide();

    move_pointer(window, window.rect().center());
    for (auto shape : { Qt::DragMoveCursor, Qt::SizeHorCursor }) {
        QApplication::setOverrideCursor(shape);
        move_pointer(window, edge);
        expect_override_cursor(shape);
        move_pointer(window, window.rect().center());
        expect_override_cursor(shape);
        QApplication::restoreOverrideCursor();
        EXPECT(!QApplication::overrideCursor());
    }
    window.hide();
}
#endif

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
    EXPECT(QTest::qWaitFor([&] { return first->view().title() == "Extension new tab"_utf16; }));

    first->deleteLater();
    second->deleteLater();
    EXPECT(QTest::qWaitFor([&] { return !first && !second; }));
    for (auto& other : other_windows) {
        if (other)
            other->show();
    }
}
#endif

static BrowserWindow& new_window_with_blank_tabs(size_t count)
{
    auto& window = Application::the().new_window({});
    for (size_t i = 0; i < count; ++i)
        window.create_new_tab(i == 0 ? Web::HTML::ActivateTab::Yes : Web::HTML::ActivateTab::No, BrowserWindow::TabLocation::end());
    return window;
}

static auto delete_after_test(BrowserWindow& window)
{
    return ScopeGuard([window = QPointer { &window }] { delete window.data(); });
}

static void drag_tab_to_position(BrowserWindow& window, QPoint start, QPoint destination, Function<void()> const& before_release = {})
{
    auto* bar = window.tab_widget().tab_bar();
    QMouseEvent press(QEvent::MouseButtonPress, start, bar->mapToGlobal(start), Qt::LeftButton, Qt::LeftButton, Qt::NoModifier);
    QApplication::sendEvent(bar, &press);

    // NB: The drag starts at the cursor, which a synthetic mouse move leaves in place.
    auto global_destination = bar->mapToGlobal(destination);
    QCursor::setPos(global_destination);
    QMouseEvent move(QEvent::MouseMove, destination, global_destination, Qt::NoButton, Qt::LeftButton, Qt::NoModifier);
    QApplication::sendEvent(bar, &move);
    if (before_release)
        before_release();

    QMouseEvent release(QEvent::MouseButtonRelease, destination, global_destination, Qt::LeftButton, Qt::NoButton, Qt::NoModifier);
    QApplication::sendEvent(bar, &release);
}

static void drag_tab(BrowserWindow& window, int index, int target_index, Function<void()> const& before_release = {})
{
    auto* bar = window.tab_widget().tab_bar();
    drag_tab_to_position(window, bar->tabRect(index).center(), bar->tabRect(target_index).center(), before_release);
}

static QAction& tab_menu_action(Tab& tab, QString const& label)
{
    auto& menu = *tab.context_menu();
    menu.aboutToShow();
    for (auto* action : menu.actions()) {
        if (action->text().remove('&') == label)
            return *action;
    }
    warnln("No menu action with the label '{}'", label);
    VERIFY_NOT_REACHED();
}

static void set_new_tab_page(URL::URL const& url)
{
    Application::settings().apply_changes(ByteString::formatted(R"({{"newTabPageURL":"{}"}})", url));
}

TEST_CASE(extension_new_tab_page_at_startup_in_new_windows_and_on_home)
{
    auto& application = Application::the();
    auto& settings = Application::settings();
    auto original = settings.new_tab_page_url();
    ScopeGuard restore([&] { set_new_tab_page(original); });

    auto custom = URL::Parser::basic_parse("data:text/html,<title>Custom</title>"sv).release_value();
    for (auto const& configured : { URL::about_newtab(), custom }) {
        set_new_tab_page(configured);
        auto expected_title = configured == custom ? "Custom"_utf16 : "Extension new tab"_utf16;
        auto check_page = [&](BrowserWindow& window) {
            EXPECT(QTest::qWaitFor([&] { return window.view().title() == expected_title && !window.view().is_loading(); }));
            EXPECT(window.current_tab()->url_is_hidden());
            EXPECT_EQ(window.focusWidget(), &window.current_tab()->location_edit());
        };

        auto& startup = application.new_window({ configured });
        auto close_startup = delete_after_test(startup);
        check_page(startup);

        auto& window = application.open_new_window(WebView::IsPrivate::No);
        auto close_window = delete_after_test(window);
        check_page(window);

        window.view().load(URL::about_blank());
        VERIFY(QTest::qWaitFor([&] { return window.view().url() == URL::about_blank() && !window.view().is_loading(); }));
        application.navigate_home_action()->trigger();
        EXPECT(QTest::qWaitFor([&] { return window.view().title() == expected_title && !window.view().is_loading(); }));

        application.open_startup_tabs(window, { configured });
        check_page(window);
    }

    set_new_tab_page(URL::about_newtab());
    auto& private_window = application.open_new_window(WebView::IsPrivate::Yes);
    auto close_private_window = delete_after_test(private_window);
    EXPECT(QTest::qWaitFor([&] { return private_window.view().url() == URL::about_newtab(); }));
}

TEST_CASE(vertical_tabs_share_the_toolbar_background)
{
    if (SystemAppearance::prefers_reduced_motion())
        return;

    auto& window = new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(window);
    auto& tabs = window.tab_widget();
    VERIFY(QTest::qWaitFor([&] { return tabs.isVisible(); }));
    tabs.set_vertical_tabs_enabled(true);
    auto* column = tabs.findChild<QWidget*>("LadybirdVerticalTabBar");
    VERIFY(column);

    auto background = [](QWidget& widget) {
        QImage image(widget.size(), QImage::Format_ARGB32_Premultiplied);
        image.fill(Qt::transparent);
        widget.render(&image, {}, {}, QWidget::DrawWindowBackground);
        return image;
    };

    auto expect_toolbar_color = [&] {
        auto sidebar = background(*column);
        auto toolbar_color = Theme::chrome(tabs).toolbar;
        for (int y = 0; y < sidebar.height(); ++y)
            EXPECT_EQ(sidebar.pixelColor(12, y), toolbar_color);
    };

    for (bool expanded : { false, true }) {
        tabs.set_vertical_tabs_expanded(expanded);
        auto* strip = tabs.findChild<QWidget*>("LadybirdFloatingSidebarButtons");
        VERIFY(strip && strip->isVisible());
        auto* animation = tabs.findChild<QAbstractAnimation*>("LadybirdSidebarAnimation");
        VERIFY(animation && animation->state() == QAbstractAnimation::Running);
        for (int step : { 1, 3 }) {
            animation->setCurrentTime(animation->duration() * step / 4);
            auto buttons = background(*strip);
            auto header = background(*column);
            for (int y : { 1, strip->height() / 2, strip->height() - 2 })
                EXPECT_EQ(buttons.pixel(12, y), header.pixel(12, y));
        }
        animation->setCurrentTime(animation->duration());
        expect_toolbar_color();
    }
    tabs.set_everything_in_sidebar(true);
    // The sidebar's background depends on where its footer is, which is laid out on the next turn of the event loop.
    auto* footer = column->findChild<QWidget*>("LadybirdSidebarFooter");
    VERIFY(footer);
    VERIFY(QTest::qWaitFor([&] { return footer->y() > column->height() / 2; }));
    expect_toolbar_color();

    if (Theme::has_increased_contrast())
        return;

    auto check_icon = [&](ChromeIcon icon, QIcon::Mode mode, QColor color) {
        auto actual = create_chrome_icon(icon, Theme::chrome_palette(tabs)).pixmap(16, 16, mode);
        auto expected = create_chrome_icon(icon, color).pixmap(16, 16);
        EXPECT(actual.toImage() == expected.toImage());
    };
    auto dark_strip = R"({"frame":[0,0,0,255],"toolbar":[255,255,255,255],"icons":[0,0,0,255],"tab_background_text":[255,255,255,255],"tab_text":[0,0,0,255]})"sv;
    VERIFY(Theme::set_extension_colors(window, dark_strip));
    check_icon(ChromeIcon::Globe, QIcon::Normal, Qt::white);
    check_icon(ChromeIcon::Globe, QIcon::Selected, Qt::black);
    check_icon(ChromeIcon::WindowMinimize, QIcon::Active, Theme::panel().text);

    auto dark_tab = R"({"frame":[255,255,255,255],"tab_background_text":[196,43,28,255],"tab_selected":[0,0,0,255],"tab_text":[255,255,255,255]})"sv;
    VERIFY(Theme::set_extension_colors(window, dark_tab));
    check_icon(ChromeIcon::WindowClose, QIcon::Active, Qt::white);
    check_icon(ChromeIcon::Volume, QIcon::Selected, Qt::white);
    QToolButton badge(&window);
    badge.resize(18, 18);
    auto frame = ChromeStyle::control_frame_colors(badge, ChromeStyle::ControlFrameStyle::ActiveTabOverlay);
    VERIFY(frame.has_value());
    EXPECT_EQ(frame->background, QColor(Qt::black));
    QImage capture_badge(badge.size(), QImage::Format_ARGB32_Premultiplied);
    capture_badge.fill(Qt::transparent);
    QPainter painter(&capture_badge);
    ChromeStyle::paint_tab_badge_frame(painter, badge);
    painter.end();
    EXPECT_EQ(capture_badge.pixelColor(badge.rect().center()), QColor(Qt::black));

    // With everything in the sidebar, the toolbar buttons still need the background their icons were drawn for.
    auto colors = R"({"toolbar":[255,255,255,255],"sidebar":[0,0,0,255]})"sv;
    VERIFY(Theme::set_extension_colors(window, colors));
    SystemAppearance::notify_widgets_of_palette_change(&window);
    auto themed = background(*column);
    EXPECT_EQ(themed.pixelColor(12, column->height() / 2), QColor(Qt::black));
    for (auto* name : { "LadybirdNavigationButtons", "LadybirdSidebarFooter" }) {
        auto* row = column->findChild<QWidget*>(name);
        VERIFY(row);
        EXPECT_EQ(themed.pixelColor(row->mapTo(column, row->rect().center())), QColor(Qt::white));
    }
}

TEST_CASE(ladybird_button_keeps_its_place_as_the_sidebar_toggles)
{
    auto& window = new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(window);
    auto& tabs = window.tab_widget();
    VERIFY(QTest::qWaitFor([&] { return tabs.isVisible(); }));
    tabs.set_vertical_tabs_enabled(true);
    auto* navigation = tabs.findChild<QWidget*>("LadybirdNavigationButtons");
    VERIFY(navigation);

    auto toggle = [&](bool expanded) {
        tabs.set_vertical_tabs_expanded(expanded);
        auto* animation = tabs.findChild<QAbstractAnimation*>("LadybirdSidebarAnimation");
        if (animation && animation->state() == QAbstractAnimation::Running) {
            animation->setCurrentTime(animation->duration() - 1);
            auto navigation_x = navigation->mapTo(&tabs, QPoint()).x();
            animation->setCurrentTime(animation->duration());
            // The toolbar reaches its place as the animation ends, rather than after it.
            if (!expanded)
                EXPECT_EQ(navigation->mapTo(&tabs, QPoint()).x(), navigation_x);
        }
        VERIFY(QTest::qWaitFor([&] { return !tabs.vertical_tabs_are_toggling() && window.ladybird_button().isVisible(); }));
        QCoreApplication::sendPostedEvents();
        return window.ladybird_button().mapTo(&tabs, QPoint()).x();
    };

    auto expanded_x = toggle(true);
    EXPECT_EQ(toggle(false), expanded_x);
    EXPECT_EQ(toggle(true), expanded_x);
}

// Has every window put its tabs on the side, collapsed, until the test is over.
static auto put_tabs_on_the_side(WebView::VerticalTabsPosition position)
{
    auto& settings = Application::settings();
    auto old_tab_settings = settings.tab_settings();
    auto delay = settings.config_variable_as_integer<int>(WebView::ConfigVariableID::VerticalTabsHoverExpandDelay);
    settings.set_config_variable(WebView::ConfigVariableID::VerticalTabsHoverExpandDelay, 0);
    auto tab_settings = old_tab_settings;
    tab_settings.vertical_tabs_enabled = true;
    tab_settings.everything_in_sidebar = false;
    tab_settings.vertical_tabs_expand_on_hover = true;
    tab_settings.vertical_tabs_position = position;
    settings.set_tab_settings(tab_settings);
    tab_settings.vertical_tabs_expanded = false;
    settings.set_tab_settings(tab_settings);
    QCursor::setPos(-1000, -1000);
    return ScopeGuard([&settings, old_tab_settings, delay] {
        settings.set_tab_settings(old_tab_settings);
        settings.set_config_variable(WebView::ConfigVariableID::VerticalTabsHoverExpandDelay, delay);
        QCursor::setPos(-1000, -1000);
    });
}

struct NarrowingSidebar {
    NarrowingSidebar(BrowserWindow& window, WebView::VerticalTabsPosition position)
        : tabs(window.tab_widget())
        , column(*tabs.findChild<QWidget*>("LadybirdVerticalTabBar"))
        , on_right(position == WebView::VerticalTabsPosition::Right)
    {
        window.setGeometry(100, 20, 1000, 600);
        VERIFY(QTest::qWaitFor([&] { return window.isActiveWindow() && window.current_tab()->is_loaded() && column.width() == rail_width; }));
    }

    // How much of the window's width the page leaves to the sidebar.
    int room_beside_page() const
    {
        auto page_left = tabs.page_column().mapTo(&tabs, QPoint()).x();
        auto page_right = page_left + tabs.page_column().width();
        EXPECT_EQ(on_right ? page_left : page_right, on_right ? 0 : tabs.width());
        return on_right ? tabs.width() - page_right : page_left;
    }

    QAbstractAnimation& running_animation(char const* name) const
    {
        auto* animation = tabs.findChild<QAbstractAnimation*>(name);
        VERIFY(animation && animation->state() == QAbstractAnimation::Running);
        return *animation;
    }

    QPoint pointer_position(bool over_sidebar) const
    {
        auto x = over_sidebar ? rail_width / 2 : tabs.width() / 2;
        return tabs.mapToGlobal(QPoint(on_right ? tabs.width() - x : x, tabs.height() - 40));
    }

    void move_pointer_to_sidebar(bool over_sidebar) const
    {
        auto position = pointer_position(over_sidebar);
        QCursor::setPos(position);
        QtGuiTest::synthesizeMouseEvent(position, Qt::NoButton, Qt::NoButton, QEvent::MouseMove, Qt::NoModifier);
    }

    TabWidget& tabs;
    QWidget& column;
    int const rail_width { browser_chrome_layout_policy().collapsed_sidebar_width };
    bool const on_right;
};

TEST_CASE(page_resizes_along_with_the_toggling_sidebar)
{
    if (SystemAppearance::prefers_reduced_motion())
        return;

    for (auto position : { WebView::VerticalTabsPosition::Left, WebView::VerticalTabsPosition::Right }) {
        auto restore_settings = put_tabs_on_the_side(position);
        auto& window = new_window_with_blank_tabs(1);
        auto cleanup = delete_after_test(window);
        NarrowingSidebar sidebar(window, position);
        auto& tabs = sidebar.tabs;
        auto& location_edit = window.current_tab()->location_edit();
        window.toggle_sidebar();
        auto* sidebar_buttons = tabs.findChild<QWidget*>("LadybirdFloatingSidebarButtons");
        VERIFY(sidebar_buttons);

        // The page fills the rest of the window at every step, so what it centers never overshoots.
        auto check_steps = [&] {
            auto& animation = sidebar.running_animation("LadybirdSidebarAnimation");
            for (int step : { 0, 1, 2, 3 }) {
                animation.setCurrentTime(animation.duration() * step / 4);
                EXPECT_EQ(sidebar.room_beside_page(), sidebar.column.width());
                // The toolbar's contents stay clear of the pictures of the sidebar's buttons.
                auto field_left = location_edit.mapTo(&window, QPoint()).x() - tabs.mapTo(&window, QPoint()).x();
                if (sidebar.on_right)
                    EXPECT(field_left + location_edit.width() <= sidebar_buttons->x());
                else
                    EXPECT(field_left >= sidebar_buttons->geometry().right());
            }
            EXPECT(sidebar.column.width() > sidebar.rail_width);
        };
        auto wait_until_settled = [&] {
            VERIFY(QTest::qWaitFor([&] { return !tabs.vertical_tabs_are_toggling(); }));
            EXPECT_EQ(sidebar.room_beside_page(), sidebar.column.width());
        };

        check_steps();
        wait_until_settled();
        auto open_width = sidebar.column.width();
        EXPECT(open_width > sidebar.rail_width);
        window.toggle_sidebar();
        check_steps();
        wait_until_settled();
        EXPECT_EQ(sidebar.column.width(), sidebar.rail_width);

        // A toggle that is reversed midway goes back from where the sidebar is.
        for (int i = 0; i < 2; ++i) {
            window.toggle_sidebar();
            auto& animation = sidebar.running_animation("LadybirdSidebarAnimation");
            animation.setCurrentTime(animation.duration() / 3);
            auto width = sidebar.column.width();
            EXPECT(width > sidebar.rail_width && width < open_width);
            window.toggle_sidebar();
            animation.setCurrentTime(0);
            EXPECT_EQ(sidebar.column.width(), width);
            EXPECT_EQ(sidebar.room_beside_page(), width);
            wait_until_settled();
            EXPECT_EQ(sidebar.column.width(), i == 0 ? sidebar.rail_width : open_width);
            if (i == 0) {
                window.toggle_sidebar();
                wait_until_settled();
            }
        }
    }
}

TEST_CASE(sidebar_expanded_on_hover_animates_both_ways)
{
    if (SystemAppearance::prefers_reduced_motion())
        return;

    auto& settings = Application::settings();
    auto duration = settings.config_variable_as_integer<int>(WebView::ConfigVariableID::VerticalTabsHoverExpandAnimationDuration);
    ScopeGuard restore_duration = [&] {
        settings.set_config_variable(WebView::ConfigVariableID::VerticalTabsHoverExpandAnimationDuration, duration);
    };

    for (auto position : { WebView::VerticalTabsPosition::Left, WebView::VerticalTabsPosition::Right }) {
        auto restore_settings = put_tabs_on_the_side(position);
        auto& window = new_window_with_blank_tabs(1);
        auto cleanup = delete_after_test(window);
        NarrowingSidebar sidebar(window, position);
        // The steps are checked by hand, so this only has to be long enough for the animation not to end meanwhile.
        settings.set_config_variable(WebView::ConfigVariableID::VerticalTabsHoverExpandAnimationDuration, 2000);

        auto pause_midway = [&] {
            auto& animation = sidebar.running_animation("LadybirdSidebarAnimation");
            animation.setCurrentTime(animation.duration() / 2);
            // Only the sidebar moves, over the page.
            EXPECT_EQ(sidebar.room_beside_page(), sidebar.rail_width);
            return sidebar.column.width();
        };
        auto finish = [&] {
            auto& animation = sidebar.running_animation("LadybirdSidebarAnimation");
            animation.setCurrentTime(animation.duration());
            EXPECT_EQ(sidebar.room_beside_page(), sidebar.rail_width);
            return sidebar.column.width();
        };
        auto wait_for_motion = [&] {
            VERIFY(QTest::qWaitFor([&] {
                auto* animation = sidebar.tabs.findChild<QAbstractAnimation*>("LadybirdSidebarAnimation");
                return animation && animation->state() == QAbstractAnimation::Running;
            }));
        };

        sidebar.move_pointer_to_sidebar(true);
        wait_for_motion();
        EXPECT(pause_midway() > sidebar.rail_width);
        auto open_width = finish();
        EXPECT(open_width > sidebar.rail_width);

        sidebar.move_pointer_to_sidebar(false);
        wait_for_motion();
        auto midway_width = pause_midway();
        EXPECT(midway_width > sidebar.rail_width && midway_width < open_width);
        EXPECT_EQ(finish(), sidebar.rail_width);

        // A pointer that returns to the sidebar while it narrows widens it again, from where it is.
        sidebar.move_pointer_to_sidebar(true);
        wait_for_motion();
        finish();
        sidebar.move_pointer_to_sidebar(false);
        wait_for_motion();
        midway_width = pause_midway();
        sidebar.move_pointer_to_sidebar(true);
        VERIFY(QTest::qWaitFor([&] { return sidebar.column.width() > midway_width; }));
        EXPECT_EQ(finish(), open_width);

        // So does one that returns right before the sidebar has narrowed. The window gets the move directly, as the event
        // loop must not run before the animation ends.
        sidebar.move_pointer_to_sidebar(false);
        wait_for_motion();
        pause_midway();
        auto rail_position = sidebar.pointer_position(true);
        QCursor::setPos(rail_position);
        QMouseEvent move(QEvent::MouseMove, window.mapFromGlobal(rail_position), rail_position, Qt::NoButton, Qt::NoButton, Qt::NoModifier);
        QCoreApplication::sendEvent(window.windowHandle(), &move);
        EXPECT_EQ(finish(), open_width);

        // Opening the sidebar for good while it is over the page moves only the page.
        window.toggle_sidebar();
        auto& toggle = sidebar.running_animation("LadybirdSidebarAnimation");
        toggle.setCurrentTime(toggle.duration() / 2);
        EXPECT_EQ(sidebar.column.width(), open_width);
        EXPECT(sidebar.room_beside_page() > sidebar.rail_width && sidebar.room_beside_page() < open_width);
        VERIFY(QTest::qWaitFor([&] { return !sidebar.tabs.vertical_tabs_are_toggling(); }));
        EXPECT_EQ(sidebar.room_beside_page(), open_width);
    }
}

class LeaveEventBlocker final : public QObject {
public:
    LeaveEventBlocker() { qApp->installEventFilter(this); }

private:
    virtual bool eventFilter(QObject*, QEvent* event) override { return event->type() == QEvent::Leave; }
};

TEST_CASE(sidebar_expanded_on_hover_stays_while_it_is_in_use)
{
    auto& settings = Application::settings();
    auto collapse_delay = settings.config_variable_as_integer<int>(WebView::ConfigVariableID::VerticalTabsHoverCollapseDelay);
    ScopeGuard restore_collapse_delay = [&] {
        settings.set_config_variable(WebView::ConfigVariableID::VerticalTabsHoverCollapseDelay, collapse_delay);
    };
    for (auto position : { WebView::VerticalTabsPosition::Left, WebView::VerticalTabsPosition::Right }) {
        auto restore_settings = put_tabs_on_the_side(position);
        auto& window = new_window_with_blank_tabs(1);
        auto cleanup = delete_after_test(window);
        NarrowingSidebar sidebar(window, position);
        auto& tabs = sidebar.tabs;
        auto is_collapsed = [&] { return !tabs.sidebar_is_moving() && sidebar.column.width() == sidebar.rail_width; };
        auto is_expanded = [&] { return !tabs.sidebar_is_moving() && sidebar.column.width() > sidebar.rail_width; };
        // The distance is from the window's edge that the sidebar is on.
        auto move_pointer = [&](int distance, int y) {
            auto global_position = tabs.mapToGlobal(QPoint(sidebar.on_right ? tabs.width() - 1 - distance : distance, y));
            QCursor::setPos(global_position);
            QtGuiTest::synthesizeMouseEvent(global_position, Qt::NoButton, Qt::NoButton, QEvent::MouseMove, Qt::NoModifier);
        };
        auto middle_y = tabs.height() / 2;

        // Neither the address field nor a pointer over the toolbar has the collapsed sidebar expand.
        window.current_tab()->focus_location_editor();
        move_pointer(sidebar.rail_width / 2, sidebar.column.y() / 2);
        QTest::qWait(300);
        EXPECT(is_collapsed());
        window.view().setFocus();

        // The pointer can go to anywhere on the collapsed sidebar, and stray a little from the expanded one.
        move_pointer(sidebar.rail_width - 2, middle_y);
        VERIFY(QTest::qWaitFor(is_expanded));
        EXPECT_EQ(sidebar.room_beside_page(), sidebar.rail_width);
        move_pointer(sidebar.column.width() + 10, middle_y);
        QTest::qWait(500);
        EXPECT(is_expanded());
        move_pointer(sidebar.column.width() + 40, middle_y);
        VERIFY(QTest::qWaitFor(is_collapsed));

        // The sidebar has a delay of its own to collapse.
        settings.set_config_variable(WebView::ConfigVariableID::VerticalTabsHoverCollapseDelay, 600);
        move_pointer(sidebar.rail_width / 2, middle_y);
        VERIFY(QTest::qWaitFor(is_expanded));
        move_pointer(tabs.width() / 2, middle_y);
        QTest::qWait(300);
        EXPECT(is_expanded());
        VERIFY(QTest::qWaitFor(is_collapsed));
        settings.set_config_variable(WebView::ConfigVariableID::VerticalTabsHoverCollapseDelay, collapse_delay);

        // A pointer that comes back once the sidebar has collapsed waits for it to expand like any other.
        settings.set_config_variable(WebView::ConfigVariableID::VerticalTabsHoverExpandDelay, 200);
        move_pointer(sidebar.rail_width / 2, middle_y);
        EXPECT(is_collapsed());
        VERIFY(QTest::qWaitFor(is_expanded));
        settings.set_config_variable(WebView::ConfigVariableID::VerticalTabsHoverExpandDelay, 0);

        // A menu keeps the expanded sidebar as it is, and the collapsed one as well.
        QMenu menu(&window);
        menu.addAction("Item");
        menu.popup(window.mapToGlobal(window.rect().center()));
        QCursor::setPos(-1000, -1000);
        QTest::qWait(500);
        EXPECT(is_expanded());
        menu.close();
        VERIFY(QTest::qWaitFor(is_collapsed));
        menu.popup(window.mapToGlobal(window.rect().center()));
        auto rail_position = sidebar.pointer_position(true);
        QCursor::setPos(rail_position);
        QMouseEvent move(QEvent::MouseMove, window.mapFromGlobal(rail_position), rail_position, Qt::NoButton, Qt::NoButton, Qt::NoModifier);
        QCoreApplication::sendEvent(window.windowHandle(), &move);
        QTest::qWait(300);
        EXPECT(is_collapsed());
        menu.close();
        move_pointer(tabs.width() / 2, middle_y);

        // That also goes for a menu that opens, such as with a shortcut, just before the sidebar would expand. Qt has the
        // pointer leave the window for the menu, but only a moment later.
        {
            LeaveEventBlocker leave_event_blocker;
            move_pointer(sidebar.rail_width / 2, middle_y);
            menu.popup(window.mapToGlobal(window.rect().center()));
            QTest::qWait(300);
            EXPECT(is_collapsed());
        }
        menu.close();
        move_pointer(tabs.width() / 2, middle_y);

        // The new tab page only has the sidebar show where it would hide completely.
        auto& tab = window.new_tab_from_url(settings.new_tab_page_url(), Web::HTML::ActivateTab::Yes, BrowserWindow::TabLocation::end());
        VERIFY(QTest::qWaitFor([&] { return tab.is_loaded() && tab.is_new_tab_page(); }));
        QTest::qWait(300);
        EXPECT(is_collapsed());

        // Without the setting, the sidebar stays collapsed.
        auto tab_settings = settings.tab_settings();
        tab_settings.vertical_tabs_expand_on_hover = false;
        settings.set_tab_settings(tab_settings);
        move_pointer(sidebar.rail_width / 2, middle_y);
        QTest::qWait(300);
        EXPECT(is_collapsed());
    }
}

TEST_CASE(reversed_toggle_of_hovered_sidebar_keeps_pinned_tabs_in_place)
{
    if (SystemAppearance::prefers_reduced_motion())
        return;

    static constexpr int PINNED_TABS = 4;
    auto restore_settings = put_tabs_on_the_side(WebView::VerticalTabsPosition::Left);
    auto& window = new_window_with_blank_tabs(PINNED_TABS + 1);
    auto cleanup = delete_after_test(window);
    for (int i = 0; i < PINNED_TABS; ++i)
        window.pin_tab(*window.tab_at(i));
    NarrowingSidebar sidebar(window, WebView::VerticalTabsPosition::Left);
    auto& bar = *sidebar.tabs.findChild<TabBar*>();
    // The tooltip of a tab only tells where the tab is while its title is cut off.
    for (int i = 0; i < bar.count(); ++i)
        bar.setTabText(i, QString(200, 'W'));

    // Where the tabs are shown, with the unpinned one last.
    auto tab_rects = [&] {
        QList<QRect> rects;
        for (int y = 0; y < bar.height(); y += 2) {
            for (int x = 0; x < bar.width(); x += 2) {
                if (auto tooltip = bar.tooltip_at({ x, y }); tooltip.has_value() && !rects.contains(tooltip->rect))
                    rects.append(tooltip->rect);
            }
        }
        std::ranges::sort(rects, {}, [](auto const& rect) { return std::pair { rect.y(), rect.x() }; });
        VERIFY(rects.size() == PINNED_TABS + 1);
        return rects;
    };
    // The unpinned tab is as wide as the sidebar allows. The edges of the others are rounded on their own.
    auto expect_tabs_fit = [&] {
        auto rects = tab_rects();
        for (auto const& rect : rects)
            EXPECT(rect.right() <= rects.last().right() + 1);
    };

    sidebar.move_pointer_to_sidebar(true);
    VERIFY(QTest::qWaitFor([&] { return sidebar.column.width() > sidebar.rail_width; }));
    auto& hover = sidebar.running_animation("LadybirdSidebarAnimation");
    hover.setCurrentTime(hover.duration());

    // The pinned tabs move from the rows they have in the hovered sidebar toward their grid. Each reversal has them turn
    // around where they are.
    window.toggle_sidebar();
    auto& animation = sidebar.running_animation("LadybirdSidebarAnimation");
    for (int i = 0; i < 3; ++i) {
        for (int step : { 1, 2, 3 }) {
            animation.setCurrentTime(animation.duration() * step / 8);
            expect_tabs_fit();
        }
        auto rects = tab_rects();
        window.toggle_sidebar();
        animation.setCurrentTime(0);
        EXPECT(tab_rects() == rects);
    }
    for (int step : { 2, 4, 6 }) {
        animation.setCurrentTime(animation.duration() * step / 8);
        expect_tabs_fit();
    }
}

// Has every window put everything in the sidebar until the test is over.
static auto put_everything_in_sidebar(bool expanded, WebView::VerticalTabsPosition position = WebView::VerticalTabsPosition::Left)
{
    auto& settings = Application::settings();
    auto old_tab_settings = settings.tab_settings();
    auto delay = settings.config_variable_as_integer<int>(WebView::ConfigVariableID::VerticalTabsHoverExpandDelay);
    settings.set_config_variable(WebView::ConfigVariableID::VerticalTabsHoverExpandDelay, 0);
    auto tab_settings = old_tab_settings;
    tab_settings.vertical_tabs_enabled = true;
    tab_settings.everything_in_sidebar = true;
    tab_settings.vertical_tabs_position = position;
    settings.set_tab_settings(tab_settings);
    // Showing everything in the sidebar opens it.
    tab_settings.vertical_tabs_expanded = expanded;
    settings.set_tab_settings(tab_settings);
    QCursor::setPos(-1000, -1000);
    return ScopeGuard([&settings, old_tab_settings, delay] {
        settings.set_tab_settings(old_tab_settings);
        settings.set_config_variable(WebView::ConfigVariableID::VerticalTabsHoverExpandDelay, delay);
        QCursor::setPos(-1000, -1000);
    });
}

struct HidingSidebar {
    explicit HidingSidebar(BrowserWindow& window, WebView::VerticalTabsPosition position = WebView::VerticalTabsPosition::Left)
        : window(window)
        , tabs(window.tab_widget())
        , column(*tabs.findChild<QWidget*>("LadybirdVerticalTabBar"))
        , on_right(position == WebView::VerticalTabsPosition::Right)
    {
        // Presses only reach the window where it is on the screen, which is 800 px wide, and the pointer goes to both edges.
        window.setGeometry(100, 20, 680, 600);
        VERIFY(QTest::qWaitFor([&] { return window.isActiveWindow() && window.current_tab()->is_loaded(); }));
        window.view().setFocus();
    }

    // How much of the sidebar is in the window.
    int visible_width() const { return on_right ? tabs.width() - column.x() : column.x() + column.width(); }
    bool is_shown() const { return !tabs.sidebar_is_moving() && visible_width() == column.width(); }
    bool is_out_of_window() const { return !tabs.sidebar_is_moving() && visible_width() <= 0; }
    bool wait_until_shown() const
    {
        return QTest::qWaitFor([&] { return is_shown(); });
    }
    bool wait_until_out_of_window() const
    {
        return QTest::qWaitFor([&] { return is_out_of_window(); });
    }
    QRect page_rect() const { return { tabs.page_column().mapTo(&tabs, QPoint()), tabs.page_column().size() }; }
    // The part of the window that is left beside this much of the sidebar.
    QRect rect_beside(int sidebar_width) const { return tabs.rect().adjusted(on_right ? 0 : sidebar_width, 0, on_right ? -sidebar_width : 0, 0); }
    // The point in the middle of the window's height that is this far from the sidebar's edge of the window.
    QPoint point_from_edge(int distance) const { return { on_right ? tabs.width() - 1 - distance : distance, tabs.height() / 2 }; }

    void move_pointer(QPoint position, Qt::MouseButton pressed_button = Qt::NoButton) const
    {
        auto global_position = tabs.mapToGlobal(position);
        QCursor::setPos(global_position);
        QtGuiTest::synthesizeMouseEvent(global_position, pressed_button, Qt::NoButton, QEvent::MouseMove, Qt::NoModifier);
    }

    BrowserWindow& window;
    TabWidget& tabs;
    QWidget& column;
    bool on_right;
};

static void expect_hidden_sidebar_leaves_the_page_the_whole_window(WebView::VerticalTabsPosition position)
{
    auto restore_settings = put_everything_in_sidebar(true, position);
    auto& window = new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(window);
    HidingSidebar sidebar(window, position);
    auto window_rect = sidebar.tabs.rect();
    auto page_beside_sidebar = sidebar.rect_beside(sidebar.column.width());
    VERIFY(QTest::qWaitFor([&] { return sidebar.is_shown() && sidebar.page_rect() == page_beside_sidebar; }));
    auto column_size = sidebar.column.size();

    // The page fills the rest of the window as it slides along with the sidebar's edge, so what it centers never overshoots.
    auto check_slide = [&] {
        if (SystemAppearance::prefers_reduced_motion())
            return;
        auto* animation = sidebar.tabs.findChild<QAbstractAnimation*>("LadybirdSidebarAnimation");
        VERIFY(animation && animation->state() == QAbstractAnimation::Running);
        animation->setCurrentTime(animation->duration() / 2);
        EXPECT(sidebar.visible_width() > 0 && sidebar.visible_width() < sidebar.column.width());
        EXPECT_EQ(sidebar.page_rect(), sidebar.rect_beside(sidebar.visible_width()));
        EXPECT_EQ(sidebar.column.size(), column_size);
    };

    window.toggle_sidebar();
    check_slide();
    VERIFY(sidebar.wait_until_out_of_window());
    EXPECT_EQ(sidebar.page_rect(), window_rect);
    EXPECT(!window.is_sidebar_expanded());
    EXPECT(window.view().hasFocus());

    window.toggle_sidebar();
    check_slide();
    VERIFY(sidebar.wait_until_shown());
    EXPECT_EQ(sidebar.page_rect(), page_beside_sidebar);

    // The sidebar can be hidden while something in it has the focus, which goes to the page.
    window.current_tab()->focus_location_editor();
    window.toggle_sidebar();
    VERIFY(sidebar.wait_until_out_of_window());
    EXPECT(window.view().hasFocus());

    // A window that opens later starts with its sidebar hidden.
    auto& other_window = new_window_with_blank_tabs(1);
    auto other_cleanup = delete_after_test(other_window);
    HidingSidebar other_sidebar(other_window, position);
    VERIFY(other_sidebar.wait_until_out_of_window());
    EXPECT_EQ(other_sidebar.page_rect(), other_sidebar.tabs.rect());
}

TEST_CASE(hidden_sidebar_leaves_the_page_the_whole_window)
{
    expect_hidden_sidebar_leaves_the_page_the_whole_window(WebView::VerticalTabsPosition::Left);
    expect_hidden_sidebar_leaves_the_page_the_whole_window(WebView::VerticalTabsPosition::Right);
}

static void expect_hidden_sidebar_shows_at_the_edge_of_the_window(WebView::VerticalTabsPosition position)
{
    auto restore_settings = put_everything_in_sidebar(false, position);
    auto& window = new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(window);
    HidingSidebar sidebar(window, position);
    VERIFY(sidebar.wait_until_out_of_window());
    auto page_rect = sidebar.page_rect();
    auto middle = sidebar.tabs.rect().center();

    // Neither a pointer over the page nor a drag that ends up at the edge shows the sidebar.
    sidebar.move_pointer(sidebar.point_from_edge(40));
    auto press_position = sidebar.tabs.mapToGlobal(sidebar.point_from_edge(40));
    auto edge = sidebar.tabs.mapToGlobal(sidebar.point_from_edge(1));
    QtGuiTest::synthesizeMouseEvent(press_position, Qt::LeftButton, Qt::LeftButton, QEvent::MouseButtonPress, Qt::NoModifier);
    sidebar.move_pointer(sidebar.point_from_edge(1), Qt::LeftButton);
    QTest::qWait(50);
    EXPECT(sidebar.is_out_of_window());
    sidebar.move_pointer(sidebar.point_from_edge(40), Qt::LeftButton);
    QtGuiTest::synthesizeMouseEvent(press_position, Qt::NoButton, Qt::LeftButton, QEvent::MouseButtonRelease, Qt::NoModifier);

    // A press at the edge before the sidebar shows is meant for the page.
    auto& settings = Application::settings();
    settings.set_config_variable(WebView::ConfigVariableID::VerticalTabsHoverExpandDelay, 100);
    sidebar.move_pointer(sidebar.point_from_edge(1));
    QtGuiTest::synthesizeMouseEvent(edge, Qt::LeftButton, Qt::LeftButton, QEvent::MouseButtonPress, Qt::NoModifier);
    QtGuiTest::synthesizeMouseEvent(edge, Qt::NoButton, Qt::LeftButton, QEvent::MouseButtonRelease, Qt::NoModifier);
    QTest::qWait(250);
    EXPECT(sidebar.is_out_of_window());

    // Something that is dragged out of the window before the sidebar shows can no longer be dropped there.
    QtGuiTest::synthesizeMouseEvent(edge, Qt::LeftButton, Qt::LeftButton, QEvent::MouseButtonPress, Qt::NoModifier);
    QMimeData mime_data;
    QDragEnterEvent drag_enter(window.windowHandle()->mapFromGlobal(edge), Qt::CopyAction, &mime_data, Qt::LeftButton, Qt::NoModifier);
    QCoreApplication::sendEvent(window.windowHandle(), &drag_enter);
    QDragLeaveEvent drag_leave;
    QCoreApplication::sendEvent(window.windowHandle(), &drag_leave);
    QTest::qWait(250);
    EXPECT(sidebar.is_out_of_window());
    QtGuiTest::synthesizeMouseEvent(edge, Qt::NoButton, Qt::LeftButton, QEvent::MouseButtonRelease, Qt::NoModifier);
    settings.set_config_variable(WebView::ConfigVariableID::VerticalTabsHoverExpandDelay, 0);
    sidebar.move_pointer(sidebar.point_from_edge(40));

    sidebar.move_pointer(sidebar.point_from_edge(1));
    VERIFY(sidebar.wait_until_shown());
    EXPECT_EQ(sidebar.page_rect(), page_rect);
    EXPECT(!window.is_sidebar_expanded());
    if (!SystemAppearance::prefers_reduced_motion()) {
        auto* animation = sidebar.tabs.findChild<QAbstractAnimation*>("LadybirdSidebarAnimation");
        VERIFY(animation);
        EXPECT_EQ(animation->duration(), settings.config_variable_as_integer<int>(WebView::ConfigVariableID::VerticalTabsHoverExpandAnimationDuration));
    }

    // It stays while the pointer is over it, and leaves after the pointer does.
    sidebar.move_pointer(sidebar.point_from_edge(sidebar.column.width() - 20));
    QTest::qWait(500);
    EXPECT(sidebar.is_shown());
    sidebar.move_pointer(middle);
    VERIFY(sidebar.wait_until_out_of_window());
    EXPECT_EQ(sidebar.page_rect(), page_rect);

    // Showing the sidebar for good while it is over the page moves only the page.
    sidebar.move_pointer(sidebar.point_from_edge(1));
    VERIFY(sidebar.wait_until_shown());
    window.toggle_sidebar();
    EXPECT_EQ(sidebar.visible_width(), sidebar.column.width());
    VERIFY(sidebar.wait_until_shown());
    EXPECT_EQ(sidebar.page_rect(), sidebar.rect_beside(sidebar.column.width()));
    sidebar.move_pointer(middle);
    QTest::qWait(500);
    EXPECT(sidebar.is_shown());

    // A pointer that enters the window at the edge and stops there shows the sidebar without another move.
    sidebar.move_pointer(sidebar.point_from_edge(1));
    window.toggle_sidebar();
    VERIFY(sidebar.wait_until_out_of_window());
    auto edge_in_window = window.windowHandle()->mapFromGlobal(edge);
    QEnterEvent enter(edge_in_window, edge_in_window, edge);
    QCoreApplication::sendEvent(window.windowHandle(), &enter);
    EXPECT(sidebar.wait_until_shown());
}

TEST_CASE(hidden_sidebar_shows_over_the_page_at_the_edge_of_the_window)
{
    expect_hidden_sidebar_shows_at_the_edge_of_the_window(WebView::VerticalTabsPosition::Left);
    expect_hidden_sidebar_shows_at_the_edge_of_the_window(WebView::VerticalTabsPosition::Right);
}

TEST_CASE(pointer_catches_the_hidden_sidebar_as_it_leaves)
{
    if (SystemAppearance::prefers_reduced_motion())
        return;

    auto restore_settings = put_everything_in_sidebar(false);
    auto& settings = Application::settings();
    auto duration = settings.config_variable_as_integer<int>(WebView::ConfigVariableID::VerticalTabsHoverExpandAnimationDuration);
    ScopeGuard restore_duration = [&] {
        settings.set_config_variable(WebView::ConfigVariableID::VerticalTabsHoverExpandAnimationDuration, duration);
    };
    auto& window = new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(window);
    HidingSidebar sidebar(window);
    VERIFY(sidebar.wait_until_out_of_window());
    auto middle = sidebar.tabs.rect().center();
    sidebar.move_pointer({ 1, middle.y() });
    VERIFY(sidebar.wait_until_shown());
    auto* animation = sidebar.tabs.findChild<QAbstractAnimation*>("LadybirdSidebarAnimation");
    VERIFY(animation);

    // The pointer returns to what is left of the sidebar, away from the window's edge.
    settings.set_config_variable(WebView::ConfigVariableID::VerticalTabsHoverExpandAnimationDuration, 2000);
    sidebar.move_pointer(middle);
    VERIFY(QTest::qWaitFor([&] { return sidebar.tabs.sidebar_is_moving(); }));
    animation->setCurrentTime(animation->duration() / 4);
    settings.set_config_variable(WebView::ConfigVariableID::VerticalTabsHoverExpandAnimationDuration, duration);
    EXPECT(sidebar.column.x() < 0 && sidebar.column.geometry().right() > 60);
    sidebar.move_pointer({ 60, middle.y() });
    VERIFY(sidebar.wait_until_shown());

    // A pointer that is still over the sidebar as the user hides it doesn't bring it back.
    window.toggle_sidebar();
    VERIFY(QTest::qWaitFor([&] { return sidebar.is_shown() && sidebar.page_rect().left() == sidebar.column.width(); }));
    window.toggle_sidebar();
    VERIFY(animation->state() == QAbstractAnimation::Running);
    animation->setCurrentTime(animation->duration() / 4);
    EXPECT(sidebar.column.geometry().right() > 62);
    sidebar.move_pointer({ 62, middle.y() });
    VERIFY(sidebar.wait_until_out_of_window());
}

TEST_CASE(hidden_sidebar_shows_while_it_is_in_use)
{
    auto restore_settings = put_everything_in_sidebar(false);
    auto& window = new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(window);
    HidingSidebar sidebar(window);
    VERIFY(sidebar.wait_until_out_of_window());

    window.current_tab()->focus_location_editor();
    VERIFY(sidebar.wait_until_shown());
    auto* panel = window.findChild<QWidget*>("LadybirdFieldPanel");
    VERIFY(panel);
    EXPECT(panel->isVisible() && panel->x() > 0 && panel->geometry().right() < sidebar.column.width());
    QTest::qWait(500);
    EXPECT(sidebar.is_shown());
    window.view().setFocus();
    VERIFY(sidebar.wait_until_out_of_window());

    // The application's own menus are shared by every window, and keep the sidebar of the one they were opened from.
    auto& history_menu = *Application::the().history_menu();
    auto expect_history_menu_keeps_sidebar = [&](auto open_history_menu) {
        sidebar.move_pointer({ 1, sidebar.tabs.height() / 2 });
        VERIFY(sidebar.wait_until_shown());
        open_history_menu();
        VERIFY(QTest::qWaitFor([&] { return QApplication::activePopupWidget() == &history_menu; }));
        QCursor::setPos(-1000, -1000);
        QTest::qWait(500);
        EXPECT(sidebar.is_shown());

        while (auto* popup = QApplication::activePopupWidget())
            popup->close();
        VERIFY(sidebar.wait_until_out_of_window());
    };
    expect_history_menu_keeps_sidebar([&] {
        auto* ladybird_menu = window.findChild<QMenu*>("LadybirdMenu");
        VERIFY(ladybird_menu);
        ladybird_menu->popup(window.mapToGlobal(window.rect().center()));
        ladybird_menu->setActiveAction(history_menu.menuAction());
        QKeyEvent open_submenu(QEvent::KeyPress, Qt::Key_Right, Qt::NoModifier);
        QApplication::sendEvent(ladybird_menu, &open_submenu);
    });
    window.menuBar()->show();
    expect_history_menu_keeps_sidebar([&] { window.menuBar()->setActiveAction(history_menu.menuAction()); });
    window.menuBar()->hide();

    // What opens from a sidebar that the user is still opening has it in its place, as it would not follow it there.
    window.toggle_sidebar();
    window.show_all_tabs();
    EXPECT_EQ(sidebar.column.x(), 0);
    auto* all_tabs_popover = QApplication::activePopupWidget();
    VERIFY(all_tabs_popover);
    all_tabs_popover->close();
    VERIFY(sidebar.wait_until_shown());
    EXPECT_EQ(sidebar.page_rect().left(), sidebar.column.width());
    window.toggle_sidebar();
    window.view().setFocus();
    VERIFY(sidebar.wait_until_out_of_window());

    // What opens from the sidebar with the keyboard opens beside it, and keeps it there until it closes.
    window.show_all_tabs();
    EXPECT(sidebar.is_shown());
    auto* popover = QApplication::activePopupWidget();
    VERIFY(popover);
    EXPECT(popover->mapToGlobal(popover->rect().bottomRight()).x() > sidebar.tabs.mapToGlobal(QPoint()).x());
    QTest::qWait(500);
    EXPECT(sidebar.is_shown());
    popover->close();
    window.view().setFocus();
    EXPECT(sidebar.wait_until_out_of_window());
}

TEST_CASE(hidden_sidebar_always_shows_on_the_new_tab_page)
{
    auto restore_settings = put_everything_in_sidebar(false);
    auto& window = new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(window);
    HidingSidebar sidebar(window);
    VERIFY(sidebar.wait_until_out_of_window());
    auto& page_tab = *window.current_tab();
    auto const& new_tab_page = Application::settings().new_tab_page_url();

    // It shows over the page without being used, and leaves once another tab is current.
    auto& tab = window.new_tab_from_url(new_tab_page, Web::HTML::ActivateTab::Yes, BrowserWindow::TabLocation::end());
    VERIFY(QTest::qWaitFor([&] { return tab.is_loaded() && tab.is_new_tab_page(); }));
    window.view().setFocus();
    VERIFY(sidebar.wait_until_shown());
    QTest::qWait(500);
    EXPECT(sidebar.is_shown());
    EXPECT_EQ(sidebar.page_rect(), sidebar.tabs.rect());
    EXPECT(!window.is_sidebar_expanded());
    sidebar.tabs.set_current_tab(&page_tab);
    VERIFY(sidebar.wait_until_out_of_window());
    sidebar.tabs.set_current_tab(&tab);
    window.view().setFocus();
    VERIFY(sidebar.wait_until_shown());

    // Collapsing the sidebar there only gives the page its room.
    window.toggle_sidebar();
    VERIFY(QTest::qWaitFor([&] { return sidebar.is_shown() && sidebar.page_rect().left() == sidebar.column.width(); }));
    window.toggle_sidebar();
    EXPECT_EQ(sidebar.column.x(), 0);
    VERIFY(QTest::qWaitFor([&] { return sidebar.is_shown() && sidebar.page_rect() == sidebar.tabs.rect(); }));
    QTest::qWait(500);
    EXPECT(sidebar.is_shown());

    // It leaves as the tab goes to another page.
    tab.navigate(URL::about_blank());
    VERIFY(QTest::qWaitFor([&] { return !tab.is_new_tab_page(); }));
    window.view().setFocus();
    VERIFY(sidebar.wait_until_out_of_window());
}

TEST_CASE(everything_fits_in_a_sidebar_on_either_side)
{
    auto restore_settings = put_everything_in_sidebar(true);
    auto& window = new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(window);
    HidingSidebar left_sidebar(window);
    VERIFY(left_sidebar.wait_until_shown());
    auto& tabs = left_sidebar.tabs;
    auto& column = left_sidebar.column;

    auto* navigation = window.findChild<QWidget*>("LadybirdNavigationButtons");
    auto* toggle = window.findChild<QWidget*>("LadybirdVerticalTabsToggleButton");
    auto* bookmarks = window.findChild<QWidget*>("LadybirdSidebarBookmarksButton");
    auto* downloads = window.findChild<QWidget*>("LadybirdDownloadsButton");
    auto* panel = window.findChild<QWidget*>("LadybirdFieldPanel");
    VERIFY(navigation && toggle && bookmarks && downloads && panel);
    // The button only shows once there are downloads.
    downloads->show();

    auto expect_arrangement = [&](WebView::VerticalTabsPosition position) {
        HidingSidebar sidebar(window, position);
        VERIFY(QTest::qWaitFor([&] { return sidebar.is_shown() && sidebar.page_rect() == sidebar.rect_beside(column.width()); }));
        QCoreApplication::sendPostedEvents();

        auto rect_in_column = [&](QWidget& widget) { return QRect(widget.mapTo(&column, QPoint()), widget.size()); };
        for (auto* widget : { static_cast<QWidget*>(&window.ladybird_button()), navigation, toggle, bookmarks, downloads }) {
            EXPECT(widget->isVisible());
            EXPECT(column.rect().contains(rect_in_column(*widget)));
        }
        EXPECT(rect_in_column(window.ladybird_button()).right() < rect_in_column(*navigation).left());

        // The footer starts with the sidebar's toggle, in the corner of the window.
        auto distance_from_edge = [&](QWidget& widget) {
            auto rect = rect_in_column(widget);
            return sidebar.on_right ? column.width() - 1 - rect.right() : rect.left();
        };
        EXPECT_EQ(distance_from_edge(*toggle), (browser_chrome_layout_policy().collapsed_sidebar_width - toggle->width()) / 2);
        EXPECT(distance_from_edge(*toggle) + toggle->width() <= distance_from_edge(*bookmarks));
        EXPECT(distance_from_edge(*bookmarks) + bookmarks->width() <= distance_from_edge(*downloads));

        // The address field grows over the page, and stays in the window.
        auto& location_edit = window.current_tab()->location_edit();
        window.current_tab()->focus_location_editor();
        location_edit.setProperty("autocompleteOpen", true);
        VERIFY(QTest::qWaitFor([&] { return panel->width() > column.width(); }));
        EXPECT(window.rect().contains(panel->geometry()));
        EXPECT_EQ(panel->x() < column.mapTo(&window, QPoint()).x(), sidebar.on_right);
        location_edit.setProperty("autocompleteOpen", false);
        VERIFY(QTest::qWaitFor([&] { return panel->width() < column.width(); }));
        window.view().setFocus();
    };

    expect_arrangement(WebView::VerticalTabsPosition::Left);
    tabs.set_vertical_tabs_position(WebView::VerticalTabsPosition::Right);
    expect_arrangement(WebView::VerticalTabsPosition::Right);

    // The buttons come back from where the tabs on the right side keep them.
    tabs.set_everything_in_sidebar(false);
    EXPECT(!column.isAncestorOf(&window.ladybird_button()));
    tabs.set_everything_in_sidebar(true);
    expect_arrangement(WebView::VerticalTabsPosition::Right);
    tabs.set_vertical_tabs_position(WebView::VerticalTabsPosition::Left);
    expect_arrangement(WebView::VerticalTabsPosition::Left);
}

TEST_CASE(sidebar_keeps_to_its_edge_of_a_window_narrower_than_it)
{
    auto restore_settings = put_everything_in_sidebar(false);
    auto tab_settings = Application::settings().tab_settings();
    tab_settings.vertical_tabs_expanded_width = 400;
    Application::settings().set_tab_settings(tab_settings);
    auto& window = new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(window);
    auto* toggle = window.findChild<QWidget*>("LadybirdVerticalTabsToggleButton");
    VERIFY(toggle);

    for (auto position : { WebView::VerticalTabsPosition::Left, WebView::VerticalTabsPosition::Right }) {
        HidingSidebar sidebar(window, position);
        sidebar.tabs.set_vertical_tabs_position(position);
        window.resize(300, 600);
        VERIFY(sidebar.wait_until_out_of_window());
        EXPECT(sidebar.tabs.width() < sidebar.column.width());

        sidebar.move_pointer({ sidebar.on_right ? sidebar.tabs.width() - 2 : 1, sidebar.tabs.height() / 2 });
        EXPECT(sidebar.wait_until_shown());
        EXPECT(sidebar.tabs.rect().contains(QRect(toggle->mapTo(&sidebar.tabs, QPoint()), toggle->size())));

        QCursor::setPos(-1000, -1000);
        window.view().setFocus();
        VERIFY(sidebar.wait_until_out_of_window());
    }
}

TEST_CASE(menus_open_over_the_page_from_a_sidebar_on_either_side)
{
    auto restore_settings = put_everything_in_sidebar(true);
    auto& window = new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(window);
    HidingSidebar left_sidebar(window);
    VERIFY(left_sidebar.wait_until_shown());
    auto& location_edit = window.current_tab()->location_edit();
    auto& ladybird_button = window.ladybird_button();
    auto* all_tabs_button = window.findChild<QWidget*>("LadybirdAllTabsButton");
    auto* bookmarks_button = window.findChild<QToolButton*>("LadybirdSidebarBookmarksButton");
    auto* navigation = window.findChild<QWidget*>("LadybirdNavigationButtons");
    VERIFY(all_tabs_button && bookmarks_button && navigation);

    // The menu of the back button lists the pages to go back to.
    auto& view = window.view();
    for (auto title : { "First"sv, "Second"sv }) {
        view.load(URL::create_with_data("text/html"sv, MUST(String::formatted("<title>{}</title>", title))));
        VERIFY(QTest::qWaitFor([&] { return view.title() == Utf16String::from_utf8(title) && !view.is_loading(); }));
    }
    auto* back_button = navigation->findChildren<QToolButton*>(Qt::FindDirectChildrenOnly).first();
    VERIFY(QTest::qWaitFor([&] { return back_button->isEnabled(); }));

    auto rect_on_screen = [](QWidget& widget, QRect rect) { return QRect(widget.mapToGlobal(rect.topLeft()), rect.size()); };

    auto expect_menus_open_over_page = [&](WebView::VerticalTabsPosition position) {
        HidingSidebar sidebar(window, position);
        VERIFY(QTest::qWaitFor([&] { return sidebar.is_shown() && sidebar.page_rect() == sidebar.rect_beside(sidebar.column.width()); }));
        QCoreApplication::sendPostedEvents();

        auto expect_lined_up = [&](QRect menu, QRect button) {
            if (sidebar.on_right)
                EXPECT_EQ(menu.right(), button.right());
            else
                EXPECT_EQ(menu.left(), button.left());
        };

        // Showing these menus runs an event loop of its own, so a timer has to look at them and close them.
        Optional<QRect> menu_rect;
        auto menu_direction = Qt::LayoutDirectionAuto;
        QTimer menu_timer;
        QObject::connect(&menu_timer, &QTimer::timeout, [&] {
            auto* menu = qobject_cast<QMenu*>(QApplication::activePopupWidget());
            if (!menu)
                return;
            menu_rect = menu->geometry();
            menu_direction = menu->layoutDirection();
            menu->close();
        });
        menu_timer.start(10);
        QKeyEvent open_menu(QEvent::KeyPress, Qt::Key_Space, Qt::NoModifier);
        QApplication::sendEvent(&ladybird_button, &open_menu);
        VERIFY(menu_rect.has_value());
        expect_lined_up(*menu_rect, rect_on_screen(ladybird_button, ladybird_button.tile_rect()));

        menu_rect.clear();
        auto center = back_button->rect().center();
        QContextMenuEvent open_history_menu(QContextMenuEvent::Mouse, center, back_button->mapToGlobal(center));
        QApplication::sendEvent(back_button, &open_history_menu);
        menu_timer.stop();
        VERIFY(menu_rect.has_value());
        // Qt ends the menu a pixel before the right edge of its button.
        if (sidebar.on_right)
            menu_rect->translate(1, 0);
        expect_lined_up(*menu_rect, rect_on_screen(*back_button, back_button->rect()));
        EXPECT_EQ(menu_direction, QApplication::layoutDirection());

        auto expect_menu_lined_up = [&](QWidget& button) {
            auto* menu = qobject_cast<QMenu*>(QApplication::activePopupWidget());
            VERIFY(menu);
            expect_lined_up(menu->geometry(), rect_on_screen(button, button.rect()));
            menu->close();
        };
        bookmarks_button->click();
        expect_menu_lined_up(*bookmarks_button);
        location_edit.on_display_sharing_menu_requested();
        expect_menu_lined_up(location_edit.in_use_chip(WebView::TabIndicator::SharingDisplay));

        // Without a button of its own, the list of all tabs hangs from the Ladybird button.
        EXPECT(!all_tabs_button->isVisible());
        window.show_all_tabs();
        auto* popover = as_if<Popover>(QApplication::activePopupWidget());
        VERIFY(popover);
        auto card = rect_on_screen(popover->card(), popover->card().rect());
        auto button = rect_on_screen(ladybird_button, ladybird_button.rect());
        EXPECT(sidebar.on_right ? card.right() <= button.right() : card.left() >= button.left());
        popover->close_immediately();

        // With no window manager, the window does not become active again by itself once its menus have closed.
        window.activateWindow();
    };

    expect_menus_open_over_page(WebView::VerticalTabsPosition::Left);
    left_sidebar.tabs.set_vertical_tabs_position(WebView::VerticalTabsPosition::Right);
    expect_menus_open_over_page(WebView::VerticalTabsPosition::Right);
}

TEST_CASE(collapsed_sidebar_follows_the_tab_layout)
{
    auto restore_settings = put_everything_in_sidebar(false);
    auto& window = new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(window);
    HidingSidebar sidebar(window);
    VERIFY(sidebar.wait_until_out_of_window());

    auto& tabs = sidebar.tabs;
    auto rail_width = browser_chrome_layout_policy().collapsed_sidebar_width;
    auto expect_rail = [&] {
        EXPECT(!tabs.vertical_tabs_are_toggling() && !tabs.sidebar_is_moving());
        EXPECT_EQ(sidebar.column.width(), rail_width);
        EXPECT_EQ(sidebar.column.x(), 0);
        EXPECT(sidebar.column.y() > 0);
        EXPECT_EQ(sidebar.page_rect().left(), rail_width);
    };
    auto expect_hidden = [&] {
        EXPECT(sidebar.is_out_of_window());
        EXPECT_EQ(sidebar.page_rect(), tabs.rect());
    };

    tabs.set_everything_in_sidebar(false);
    expect_rail();
    tabs.set_everything_in_sidebar(true);
    expect_hidden();

    // Tabs along the top have no sidebar to hide.
    tabs.set_vertical_tabs_enabled(false);
    EXPECT(!sidebar.column.isVisible());
    EXPECT(window.findChild<QWidget*>("LadybirdTabStrip")->isVisible());
    EXPECT_EQ(sidebar.page_rect().left(), 0);
    tabs.set_vertical_tabs_enabled(true);
    expect_hidden();

    // A layout that is chosen while the sidebar is on its way settles it.
    tabs.set_vertical_tabs_expanded(true);
    tabs.set_everything_in_sidebar(false);
    EXPECT(!tabs.sidebar_is_moving());
    EXPECT_EQ(sidebar.page_rect().left(), sidebar.column.width());
    tabs.set_vertical_tabs_expanded(false);
    tabs.set_everything_in_sidebar(true);
    EXPECT(!tabs.vertical_tabs_are_toggling());
    expect_hidden();
}

TEST_CASE(toolbar_buttons_have_equal_outer_margins)
{
    auto& window = new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(window);
    window.tab_widget().set_vertical_tabs_enabled(false);
    auto* toolbar = window.findChild<QWidget*>("LadybirdNavigationToolbar");
    VERIFY(toolbar);
    auto* navigation = toolbar->findChild<QWidget*>("LadybirdNavigationButtons");
    auto* extensions = toolbar->findChild<QToolButton*>("LadybirdExtensionsButton");
    auto* downloads = toolbar->findChild<QToolButton*>("LadybirdDownloadsButton");
    VERIFY(navigation && extensions && downloads);
    VERIFY(QTest::qWaitFor([&] { return navigation->isVisible(); }));

    if (auto* feedback = toolbar->findChild<QWidget*>("LadybirdFeedbackButton"))
        feedback->hide();
    extensions->show();
    downloads->show();
    auto right_margin = [&](QWidget& button) { return toolbar->width() - button.geometry().right() - 1; };
    VERIFY(QTest::qWaitFor([&] { return right_margin(*downloads) == navigation->x(); }));
    downloads->hide();
    VERIFY(QTest::qWaitFor([&] { return right_margin(*extensions) == navigation->x(); }));
}

TEST_CASE(horizontal_tab_toolbar_and_address_field_have_flat_fills)
{
    auto& window = new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(window);
    window.resize(1200, 720);
    auto& tabs = window.tab_widget();
    tabs.set_vertical_tabs_enabled(false);
    auto& field = window.current_tab()->location_edit();
    auto* panel = window.findChild<QWidget*>("LadybirdFieldPanel");
    auto* toolbar = window.findChild<QWidget*>("LadybirdToolbarContainer");
    VERIFY(panel && toolbar);
    VERIFY(QTest::qWaitFor([&] { return window.isActiveWindow() && field.isVisible(); }));
    field.clearFocus();

    auto render = [](QWidget& widget) {
        QImage image(widget.size(), QImage::Format_ARGB32_Premultiplied);
        image.fill(Qt::transparent);
        widget.render(&image);
        return image;
    };
    auto& bar = *tabs.tab_bar();
    auto tab = render(bar);
    auto row = render(*toolbar);
    auto center = bar.tabRect(0).center().x();
    EXPECT_EQ(tab.pixelColor(center, bar.height() - 1), row.pixelColor(0, 0));
    if (Theme::has_increased_contrast())
        return;

    EXPECT_EQ(row.pixelColor(0, 0), row.pixelColor(0, toolbar->height() - 2));
    auto idle = render(*panel);
    auto top = field.mapTo(panel, QPoint(field.width() / 2, 0));
    auto inside = top + QPoint(0, 6);
    EXPECT_EQ(idle.pixelColor(top), idle.pixelColor(inside));
    EXPECT_NE(idle.pixelColor(inside), idle.pixelColor(0, inside.y()));

    field.setFocus(Qt::MouseFocusReason);
    auto focused = render(*panel);
    EXPECT_EQ(focused.pixelColor(inside), Theme::chrome(field).field_focused);
    EXPECT_EQ(focused.pixelColor(top), focused.pixelColor(inside));

    auto colors = R"({"toolbar":[255,255,255,255],"icons":[0,0,0,255],"toolbar_field":[0,0,0,255],"toolbar_field_text":[255,255,255,255]})"sv;
    VERIFY(Theme::set_extension_colors(window, colors));
    auto palette = Theme::chrome_palette(field);
    auto icon = create_chrome_icon(ChromeIcon::StarFilled, palette);
    auto white_star = create_chrome_icon(ChromeIcon::StarFilled, QColor(Qt::white)).pixmap(16, 16).toImage();
    EXPECT_EQ(Theme::chrome(palette).icon, QColor(Qt::black));
    EXPECT(icon.pixmap(16, 16).toImage() == white_star);
    EXPECT(icon.pixmap(16, 16, QIcon::Active).toImage() == white_star);

    // The icon would be readable on the idle field, but disappear once it gets focus.
    colors = R"({"toolbar":[255,255,255,255],"icons":[50,50,50,255],"toolbar_field":[255,255,255,255],"toolbar_field_focus":[118,118,118,255],"toolbar_field_text":[0,0,0,255]})"sv;
    VERIFY(Theme::set_extension_colors(window, colors));
    auto const& chrome = Theme::chrome(field);
    EXPECT_EQ(chrome.field_focused, QColor(118, 118, 118));
    EXPECT_EQ(chrome.field_icon, QColor(Qt::black));

    auto check_suggestions = [&](StringView theme, QColor title, bool dark_field) {
        VERIFY(Theme::set_extension_colors(window, theme));
        for (auto hovered : { false, true }) {
            auto suggestions = Theme::suggestion_colors(Theme::chrome_palette(field), hovered);
            EXPECT_EQ(suggestions.text, title);
            EXPECT_EQ(suggestions.detail.lightness() > 127, dark_field);
        }
    };
    check_suggestions(R"({"color_scheme":"light","toolbar_field":[29,29,31,255],"toolbar_field_text":[255,255,255,255]})"sv, Qt::white, true);
    check_suggestions(R"({"color_scheme":"dark","toolbar_field":[255,255,255,255],"toolbar_field_text":[0,0,0,255]})"sv, Qt::black, false);

    // The title and icons switch as soon as the current tab changes. With opposite
    // foreground colors, the selected fill has to switch in the same frame.
    auto dark_tab = R"({"frame":[255,255,255,255],"toolbar":[255,255,255,255],"tab_background_text":[0,0,0,255],"tab_selected":[0,0,0,255],"tab_text":[255,255,255,255]})"sv;
    VERIFY(Theme::set_extension_colors(window, dark_tab));
    SystemAppearance::notify_widgets_of_palette_change(&window);
    window.create_new_tab(Web::HTML::ActivateTab::Yes, BrowserWindow::TabLocation::end());
    auto fill = [&](int index) { return render(bar).pixelColor(bar.tabRect(index).center().x(), bar.height() - 3); };
    VERIFY(QTest::qWaitFor([&] { return bar.currentIndex() == 1 && fill(1) == Qt::black && fill(0) != Qt::black; }));
    window.activate_tab(0);
    EXPECT_EQ(fill(0), QColor(Qt::black));
    EXPECT_NE(fill(1), QColor(Qt::black));
}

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

    // An extension can move the new tab as soon as it opens.
    auto* opened_tab = window.current_tab();
    window.move_tab(1, 2);
    EXPECT_EQ(window.current_tab(), opened_tab);
    EXPECT_EQ(window.focusWidget(), &opened_tab->location_edit());
}

TEST_CASE(closing_a_new_tab_returns_to_the_tab_it_was_opened_from)
{
    auto& window = new_window_with_blank_tabs(5);
    window.activate_tab(2);
    auto* opener = window.current_tab();
    window.open_new_tab();
    VERIFY(window.definitely_close_tab(window.tab_widget().current_index()));
    EXPECT_EQ(window.current_tab(), opener);
}

TEST_CASE(closing_a_link_returns_to_its_opener_after_going_back_to_it)
{
    auto& window = new_window_with_blank_tabs(3);
    auto* opener = window.current_tab();
    window.pin_tab(*opener);
    opener->view().open_url_in_new_tab(URL::about_blank(), Web::HTML::ActivateTab::Yes);
    window.activate_tab(1);
    VERIFY(QTest::qWaitFor([&] { return window.tab_count() == 4; }));
    auto* link = window.current_tab();
    window.activate_tab(window.tab_index(opener));
    window.activate_tab(window.tab_index(link));
    VERIFY(window.definitely_close_tab(window.tab_index(link)));
    EXPECT_EQ(window.current_tab(), opener);
}

TEST_CASE(closing_a_link_after_visiting_an_unrelated_tab_selects_its_neighbour)
{
    auto& window = new_window_with_blank_tabs(3);
    auto* neighbour = window.tab_at(1);
    auto* unrelated = window.tab_at(2);
    auto& link = window.create_deferred_tab(URL::about_blank(), BrowserWindow::TabLocation::after_current_tab());
    for (auto* tab : { &link, unrelated, &link })
        window.activate_tab(window.tab_index(tab));
    VERIFY(window.definitely_close_tab(window.tab_index(&link)));
    EXPECT_EQ(window.current_tab(), neighbour);
}

TEST_CASE(closing_a_link_first_visited_after_an_unrelated_tab_returns_to_its_opener)
{
    auto& window = new_window_with_blank_tabs(3);
    auto* opener = window.current_tab();
    auto* unrelated = window.tab_at(2);
    auto& link = window.create_deferred_tab(URL::about_blank(), BrowserWindow::TabLocation::after_current_tab());
    for (auto* tab : { unrelated, &link })
        window.activate_tab(window.tab_index(tab));
    VERIFY(window.definitely_close_tab(window.tab_index(&link)));
    EXPECT_EQ(window.current_tab(), opener);
}

TEST_CASE(closing_a_link_after_visiting_related_tabs_returns_to_its_opener)
{
    auto& window = new_window_with_blank_tabs(2);
    auto* opener = window.current_tab();
    auto location = BrowserWindow::TabLocation::after_current_tab();
    auto& first = window.create_deferred_tab(URL::about_blank(), location);
    auto& last = window.create_deferred_tab(URL::about_blank(), location);
    for (auto* tab : { &last, &first, &last })
        window.activate_tab(window.tab_index(tab));
    window.open_new_tab();
    window.activate_tab(window.tab_index(&last));
    VERIFY(window.definitely_close_tab(window.tab_index(&last)));
    EXPECT_EQ(window.current_tab(), opener);
}

TEST_CASE(closing_a_link_for_an_unrelated_successor_leaves_its_own_links_their_opener)
{
    auto& window = new_window_with_blank_tabs(3);
    auto* opener = window.current_tab();
    auto* successor = window.tab_at(2);
    auto location = BrowserWindow::TabLocation::after_current_tab();
    auto& link = window.create_deferred_tab(URL::about_blank(), location);
    window.activate_tab(window.tab_index(&link));
    auto& nested = window.create_deferred_tab(URL::about_blank(), location);
    window.view().set_tab_successor(successor->view().view_id());
    VERIFY(window.definitely_close_tab(window.tab_index(&link)));
    EXPECT_EQ(window.current_tab(), successor);

    window.activate_tab(window.tab_index(&nested));
    VERIFY(window.definitely_close_tab(window.tab_index(&nested)));
    EXPECT_EQ(window.current_tab(), opener);
}

TEST_CASE(closing_links_in_order_returns_to_the_opener_after_the_last_link)
{
    auto& window = new_window_with_blank_tabs(2);
    auto* opener = window.current_tab();
    auto location = BrowserWindow::TabLocation::after_current_tab();
    auto& first = window.create_deferred_tab(URL::about_blank(), location);
    auto& second = window.create_deferred_tab(URL::about_blank(), location);
    window.activate_tab(window.tab_index(&first));
    VERIFY(window.definitely_close_tab(window.tab_index(&first)));
    EXPECT_EQ(window.current_tab(), &second);
    VERIFY(window.definitely_close_tab(window.tab_index(&second)));
    EXPECT_EQ(window.current_tab(), opener);
}

TEST_CASE(closing_the_last_link_does_not_select_an_earlier_link_or_an_older_batch)
{
    auto& window = new_window_with_blank_tabs(2);
    auto* opener = window.current_tab();
    auto location = BrowserWindow::TabLocation::after_current_tab();
    auto& first = window.create_deferred_tab(URL::about_blank(), location);
    auto& last = window.create_deferred_tab(URL::about_blank(), location);
    window.activate_tab(window.tab_index(&last));
    VERIFY(window.definitely_close_tab(window.tab_index(&last)));
    EXPECT_EQ(window.current_tab(), opener);

    auto& next = window.create_deferred_tab(URL::about_blank(), location);
    EXPECT_EQ(window.tab_at(2), &first);
    window.activate_tab(window.tab_index(&next));
    VERIFY(window.definitely_close_tab(window.tab_index(&next)));
    EXPECT_EQ(window.current_tab(), opener);
}

TEST_CASE(closing_a_link_does_not_skip_over_an_unrelated_tab)
{
    auto& window = new_window_with_blank_tabs(2);
    auto* opener = window.current_tab();
    auto location = BrowserWindow::TabLocation::after_current_tab();
    auto& first = window.create_deferred_tab(URL::about_blank(), location);
    window.create_deferred_tab(URL::about_blank(), location);
    window.move_tab(3, 2);
    window.activate_tab(window.tab_index(&first));
    VERIFY(window.definitely_close_tab(window.tab_index(&first)));
    EXPECT_EQ(window.current_tab(), opener);
}

TEST_CASE(closing_a_link_selects_the_links_opened_from_it_before_the_rest_of_its_batch)
{
    auto& window = new_window_with_blank_tabs(2);
    auto* opener = window.current_tab();
    auto location = BrowserWindow::TabLocation::after_current_tab();
    auto& first = window.create_deferred_tab(URL::about_blank(), location);
    auto& last = window.create_deferred_tab(URL::about_blank(), location);
    window.activate_tab(window.tab_index(&first));
    auto& first_nested = window.create_deferred_tab(URL::about_blank(), location);
    auto& last_nested = window.create_deferred_tab(URL::about_blank(), location);
    for (auto* next : { &first_nested, &last_nested, &last, opener }) {
        VERIFY(window.definitely_close_tab(window.tab_widget().current_index()));
        EXPECT_EQ(window.current_tab(), next);
    }
}

TEST_CASE(a_link_that_opens_after_switching_tabs_joins_the_links_opened_from_its_source)
{
    auto& window = new_window_with_blank_tabs(2);
    auto* opener = window.current_tab();
    auto location = BrowserWindow::TabLocation::after_current_tab();
    auto& first = window.create_deferred_tab(URL::about_blank(), location);
    auto& last = window.create_deferred_tab(URL::about_blank(), location);
    window.activate_tab(window.tab_index(&first));
    auto& nested = window.create_deferred_tab(URL::about_blank(), location);

    first.view().open_url_in_new_tab(URL::about_blank(), Web::HTML::ActivateTab::No);
    window.activate_tab(window.tab_index(opener));
    EXPECT_EQ(window.tab_count(), 5);
    VERIFY(QTest::qWaitFor([&] { return window.tab_count() == 6; }));
    EXPECT_EQ(window.current_tab(), opener);

    auto* late = window.tab_at(window.tab_index(&nested) + 1);
    EXPECT_NE(late, &last);
    window.activate_tab(window.tab_index(&first));
    for (auto* next : { &nested, late, &last, opener }) {
        VERIFY(window.definitely_close_tab(window.tab_widget().current_index()));
        EXPECT_EQ(window.current_tab(), next);
    }
}

TEST_CASE(closing_links_returns_to_the_tab_that_their_closed_opener_was_opened_from)
{
    auto& window = new_window_with_blank_tabs(3);
    auto* opener = window.current_tab();
    window.open_new_tab();
    auto location = BrowserWindow::TabLocation::after_current_tab();
    auto& first = window.create_deferred_tab(URL::about_blank(), location);
    auto& last = window.create_deferred_tab(URL::about_blank(), location);
    for (auto* next : { &first, &last, opener }) {
        VERIFY(window.definitely_close_tab(window.tab_widget().current_index()));
        EXPECT_EQ(window.current_tab(), next);
    }
}

TEST_CASE(closing_a_tab_opened_by_the_browser_ui_returns_to_the_previous_tab)
{
    auto& window = new_window_with_blank_tabs(4);
    window.activate_tab(1);
    auto* previous = window.current_tab();
    auto check = [&](auto open_tab) {
        open_tab();
        EXPECT_EQ(window.tab_count(), 5);
        EXPECT_NE(window.current_tab(), previous);
        VERIFY(window.definitely_close_tab(window.tab_widget().current_index()));
        EXPECT_EQ(window.current_tab(), previous);
    };
    check([&] { window.new_tab_from_url(URL::about_version(), Web::HTML::ActivateTab::Yes, BrowserWindow::TabLocation::after_current_tab()); });
    check([&] { window.duplicate_tab(*previous); });
    check([&] { window.tab_at(2)->context_menu()->actions().first()->trigger(); });
}

TEST_CASE(closing_links_in_order_returns_to_the_opener_after_tabs_are_discarded)
{
    auto& window = new_window_with_blank_tabs(2);
    auto cleanup = delete_after_test(window);
    auto location = BrowserWindow::TabLocation::after_current_tab();
    for (int i = 0; i < 3; ++i)
        window.create_new_tab(Web::HTML::ActivateTab::No, location);
    window.activate_tab(1);
    for (int index : { 0, 2 }) {
        window.unload_tab(*window.tab_at(index));
        VERIFY(QTest::qWaitFor([&] { return !window.tab_at(index)->is_loaded(); }));
    }

    for (auto* next : { window.tab_at(2), window.tab_at(3), window.tab_at(0) }) {
        VERIFY(window.definitely_close_tab(window.tab_widget().current_index()));
        EXPECT_EQ(window.current_tab(), next);
    }
}

TEST_CASE(closing_a_tab_returns_to_an_opener_that_was_discarded_in_another_window)
{
    auto& window = new_window_with_blank_tabs(3);
    auto cleanup = delete_after_test(window);
    auto& other = new_window_with_blank_tabs(1);
    auto other_cleanup = delete_after_test(other);
    window.open_new_tab();
    window.move_tab_to_window(0, other, 1, Web::HTML::ActivateTab::No);
    other.unload_tab(*other.tab_at(1));
    VERIFY(QTest::qWaitFor([&] { return !other.tab_at(1)->is_loaded(); }));
    auto* opener = other.tab_at(1);
    other.move_tab_to_window(1, window, 0, Web::HTML::ActivateTab::No);
    VERIFY(window.definitely_close_tab(window.tab_widget().current_index()));
    EXPECT_EQ(window.current_tab(), opener);
}

TEST_CASE(an_extension_successor_takes_precedence_over_the_next_link_and_the_opener)
{
    auto& window = new_window_with_blank_tabs(2);
    auto* successor = window.tab_at(1);
    auto location = BrowserWindow::TabLocation::after_current_tab();
    auto& first = window.create_deferred_tab(URL::about_blank(), location);
    window.create_deferred_tab(URL::about_blank(), location);
    window.activate_tab(window.tab_index(&first));
    window.view().set_tab_successor(successor->view().view_id());
    VERIFY(window.definitely_close_tab(window.tab_index(&first)));
    EXPECT_EQ(window.current_tab(), successor);
}

static Tab& open_web_compat_report_review(BrowserWindow& window)
{
    window.view().on_request_web_compat_report_review({
        .page = { .url = URL::about_blank(), .user_agent = {}, .viewport_size = {} },
        .screenshot = {},
        .page_dumps = Core::Promise<String>::construct(),
    });
    return *window.current_tab();
}

static void click_report_review_button(Tab& review, char const* name)
{
    auto* button = review.view().findChild<QPushButton*>(name);
    VERIFY(button);
    button->click();
}

TEST_CASE(going_back_to_the_site_from_a_report_ignores_successors_and_links)
{
    auto& window = new_window_with_blank_tabs(2);
    auto cleanup = delete_after_test(window);
    auto* reported = window.current_tab();

    auto& review = open_web_compat_report_review(window);
    review.view().set_tab_successor(window.tab_at(2)->view().view_id());
    click_report_review_button(review, "WebCompatReportBackToSiteButton");
    EXPECT_EQ(window.current_tab(), reported);

    auto& next_review = open_web_compat_report_review(window);
    window.create_deferred_tab(URL::about_blank(), BrowserWindow::TabLocation::after_current_tab());
    click_report_review_button(next_review, "WebCompatReportBackToSiteButton");
    EXPECT_EQ(window.current_tab(), reported);
}

TEST_CASE(going_back_to_the_site_from_a_report_works_after_visiting_an_unrelated_tab)
{
    auto& window = new_window_with_blank_tabs(3);
    auto cleanup = delete_after_test(window);
    auto* reported = window.current_tab();
    auto& review = open_web_compat_report_review(window);
    window.activate_tab(3);
    window.activate_tab(window.tab_index(&review));
    click_report_review_button(review, "WebCompatReportBackToSiteButton");
    EXPECT_EQ(window.current_tab(), reported);
}

TEST_CASE(a_report_takes_its_screenshot_in_the_window_of_a_discarded_page)
{
    auto& window = new_window_with_blank_tabs(2);
    auto cleanup = delete_after_test(window);
    auto& review = open_web_compat_report_review(window);
    auto& other = new_window_with_blank_tabs(1);
    auto other_cleanup = delete_after_test(other);
    window.move_tab_to_window(window.tab_index(&review), other, 1);
    window.activate_tab(1);
    window.unload_tab(*window.tab_at(0));
    VERIFY(QTest::qWaitFor([&] { return !window.tab_at(0)->is_loaded(); }));

    click_report_review_button(review, "WebCompatReportSelectScreenshotButton");
    EXPECT(window.tab_at(0)->is_loaded());
    EXPECT_EQ(window.current_tab(), window.tab_at(0));
}

TEST_CASE(closing_a_background_tab_does_not_select_its_opener)
{
    auto& window = new_window_with_blank_tabs(2);
    auto* other = window.tab_at(1);
    window.open_new_tab();
    auto* opened = window.current_tab();
    window.activate_tab(window.tab_index(other));
    VERIFY(window.definitely_close_tab(window.tab_index(opened)));
    EXPECT_EQ(window.current_tab(), other);
}

TEST_CASE(closing_a_tab_whose_opener_left_the_window_selects_its_neighbour)
{
    auto& window = new_window_with_blank_tabs(3);
    auto* neighbour = window.tab_at(2);
    window.open_new_tab();
    auto* opened = window.current_tab();
    auto& other = new_window_with_blank_tabs(1);
    window.move_tab_to_window(0, other, 1);
    EXPECT_EQ(window.current_tab(), opened);
    VERIFY(window.definitely_close_tab(window.tab_index(opened)));
    EXPECT_EQ(window.current_tab(), neighbour);
}

static bool menu_shows(QMenu const& menu, QAction const& application_action)
{
    return any_of(menu.actions(), [&](auto const* action) { return action->text() == application_action.text(); });
}

TEST_CASE(page_menu_shows_copy_for_selected_white_space)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    WebView::ContextMenuRequest request;
    request.has_selection = true;
    auto& menu = create_context_menu(window.view(), request);

    EXPECT(menu_shows(menu, *Application::the().copy_selection_action()));
    EXPECT(!menu_shows(menu, *Application::the().reload_action()));
    menu.deleteLater();
}

TEST_CASE(page_titles_do_not_give_menu_items_a_role)
{
    auto& app = Application::the();
    auto& history = *app.history_menu();
    auto& store = Application::bookmark_store();
    QObject context;
    for (auto const& title : { "Settings"_string, "About"_string, "Quit now"_string }) {
        auto expect_no_role = [&](QMenu const& menu) {
            for (auto* action : menu.actions()) {
                if (action->text() == qstring_from_ak_string(title)) {
                    EXPECT(action->menuRole() == QAction::NoRole);
                    return;
                }
            }
            FAIL("The item is missing");
        };

        WebView::HistoryEntry entry;
        entry.url = "https://example.org/"_string;
        entry.title = title;
        update_history_menu(history, &context, { move(entry) }, {});
        expect_no_role(history);

        auto bookmark = store.add_bookmark(URL::about_blank(), title, {}).release_value();
        expect_no_role(*app.bookmarks_menu());
        store.remove_item(bookmark);

        auto folder = store.add_folder(title).release_value();
        expect_no_role(*app.bookmarks_menu());
        store.remove_item(folder);
    }
    update_history_menu(history, nullptr, {}, {});

    EXPECT(app.open_settings_action()->menuRole() == QAction::PreferencesRole);
    EXPECT(app.quit_action()->menuRole() == QAction::QuitRole);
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
    load_html(view, R"~~~(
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

TEST_CASE(a_crashed_tab_can_receive_a_frame_while_its_page_window_is_hidden)
{
    auto& window = new_window_with_blank_tabs(2);
    auto cleanup = delete_after_test(window);
    auto& view = window.view();
    load_html(view, "<title>Original</title>Original page"sv);
    VERIFY(QTest::qWaitFor([&] { return view.title() == "Original"_utf16 && !view.is_loading(); }));
    auto pid = view.web_content_pid();
    VERIFY(pid > 0);
    TRY_OR_FAIL(Core::Process::terminate_process(pid, Core::Process::TerminationMode::Forceful));
    VERIFY(QTest::qWaitFor([&] { return view.crash_overlay_active() && view.page_window_presentation() != PageWindowPresentation::Shown; }));
    EXPECT_EQ(view.page_window_presentation(), PageWindowPresentation::BackingStores);

    window.activate_tab(1);
    EXPECT(!view.isVisible());
    EXPECT_EQ(view.page_window_presentation(), PageWindowPresentation::BackingStores);
    view.reload();
    window.activate_tab(0);
    VERIFY(QTest::qWaitFor([&] { return !view.crash_overlay_active() && view.page_window_presentation() == PageWindowPresentation::Shown; }));
    EXPECT(QTest::qWaitFor([&] { return view.title() == "Original"_utf16 && !view.is_loading(); }));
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

TEST_CASE(context_menu_of_a_bookmark_opens_between_two_pixels)
{
    auto& store = Application::bookmark_store();
    if (store.root_items().is_empty())
        store.add_bookmark(URL::about_blank(), "Blank"_string, {});

    auto& window = Application::the().new_window({ URL::about_bookmarks() });
    VERIFY(QTest::qWaitFor([&] { return QApplication::activeWindow() == &window; }));
    auto& view = window.view();
    VERIFY(QTest::qWaitFor([&] { return view.title() == "Bookmarks"_utf16 && !view.is_loading(); }));

    view.set_device_pixel_ratio(2);

    // Showing the menu runs an event loop of its own, so a timer has to close it.
    QString shown_menu;
    QTimer menu_timer;
    QObject::connect(&menu_timer, &QTimer::timeout, [&] {
        if (auto* menu = qobject_cast<QMenu*>(QApplication::activePopupWidget())) {
            shown_menu = menu->title();
            menu->close();
        }
    });
    menu_timer.start(10);

    auto menu_opens_at = [&](QPointF position, QString const& title) {
        shown_menu.clear();
        QMouseEvent press(QEvent::MouseButtonPress, position, view.mapToGlobal(position), Qt::RightButton, Qt::RightButton, Qt::NoModifier);
        QApplication::sendEvent(&view, &press);
        QMouseEvent release(QEvent::MouseButtonRelease, position, view.mapToGlobal(position), Qt::RightButton, Qt::NoButton, Qt::NoModifier);
        QApplication::sendEvent(&view, &release);
        return QTest::qWaitFor([&] { return shown_menu == title; }, 1000);
    };

    // The page has no rows until it is sent the bookmarks, which can be after it has loaded.
    bool shows_rows = false;
    for (int attempt = 0; attempt < 10 && !shows_rows; ++attempt)
        shows_rows = menu_opens_at({ 400, 90 }, "Bookmark Context Menu");
    VERIFY(shows_rows);

    // The pointer can be between two CSS pixels on a screen with a high pixel density.
    EXPECT(menu_opens_at({ 400.5, 90 }, "Bookmark Context Menu"));
    EXPECT(menu_opens_at({ 400, 90.5 }, "Bookmark Context Menu"));
    EXPECT(menu_opens_at({ 400.5, 300.5 }, "Bookmarks Bar Context Menu"));
}

TEST_CASE(bookmark_dialog_only_saves_when_accepted)
{
    auto& store = Application::bookmark_store();
    auto folder = store.add_folder("Folder"_string).release_value();
    auto& window = Application::the().new_window({ URL::about_blank() });
    VERIFY(QTest::qWaitFor([&] { return QApplication::activeWindow() == &window; }));

    QWidget menu_parent;
    auto open_dialog = [&] {
        auto& menu = Application::bookmarks().create_context_menu(menu_parent, Bookmarks::ContextMenuType::Folder, folder, folder);
        for (auto* action : menu.actions()) {
            if (action->text().startsWith("Edit Folder"))
                action->trigger();
        }
        VERIFY(QTest::qWaitFor([] { return QApplication::activeModalWidget(); }));
        QPointer<QWidget> dialog = QApplication::activeModalWidget();
        EXPECT(dialog->windowFlags().testFlag(Qt::FramelessWindowHint));

        auto* title = dialog->findChild<QLineEdit*>("LadybirdBookmarkDialogTitle");
        VERIFY(title);
        VERIFY(QTest::qWaitFor([&] { return QApplication::focusWidget() == title; }));
        title->setText("Renamed");
        return dialog;
    };
    auto folder_title = [&] { return store.find_item_by_id(folder)->folder().title; };

    auto dialog = open_dialog();
    press_key_in_focused_widget(Qt::Key_Escape);
    VERIFY(QTest::qWaitFor([&] { return !dialog; }));
    EXPECT_EQ(folder_title(), "Folder"_string);

    dialog = open_dialog();
    auto* cancel = dialog->findChild<QPushButton*>("LadybirdCardDialogDismissButton");
    VERIFY(cancel);
    cancel->setFocus();
    press_key_in_focused_widget(Qt::Key_Return);
    VERIFY(QTest::qWaitFor([&] { return !dialog; }));
    EXPECT_EQ(folder_title(), "Folder"_string);

    dialog = open_dialog();
    press_key_in_focused_widget(Qt::Key_Return);
    VERIFY(QTest::qWaitFor([&] { return !dialog; }));
    EXPECT_EQ(folder_title(), "Renamed"_string);

    store.remove_item(folder);
}

TEST_CASE(menu_for_several_bookmarks_also_opens_the_ones_in_folders)
{
    auto& store = Application::bookmark_store();
    auto folder = store.add_folder("Folder"_string).release_value();
    auto nested_folder = store.add_folder("Nested folder"_string, folder).release_value();
    auto empty_folder = store.add_folder("Empty folder"_string).release_value();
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

TEST_CASE(bookmarks_bar_on_the_extension_new_tab_page)
{
    auto& settings = Application::settings();
    auto appearance = settings.appearance();
    auto configured = settings.new_tab_page_url();
    ScopeGuard restore([&] {
        set_new_tab_page(configured);
        settings.set_appearance(appearance);
    });
    settings.set_appearance({ .show_bookmarks_bar = WebView::ShowBookmarksBar::OnNewTabPage });
    set_new_tab_page(URL::about_newtab());
    auto& window = Application::the().open_new_window(WebView::IsPrivate::No);
    auto close_window = delete_after_test(window);
    auto& view = window.view();
    auto& bar = window.bookmarks_bar();
    VERIFY(QTest::qWaitFor([&] { return view.title() == "Extension new tab"_utf16 && !view.is_loading(); }));
    EXPECT(bar.isVisible());

    auto page = view.url();
    HubClientStub& hub = HubConnection::the();
    hub.new_tab_page_override_changed({});
    EXPECT(!bar.isVisible());
    hub.new_tab_page_override_changed(page);
    EXPECT(bar.isVisible());

    set_new_tab_page(URL::about_blank());
    EXPECT(!bar.isVisible());
    set_new_tab_page(URL::about_newtab());
    EXPECT(bar.isVisible());

    auto fragment = page;
    fragment.set_fragment("section"sv);
    view.load(fragment);
    VERIFY(QTest::qWaitFor([&] { return view.url() == fragment; }));
    EXPECT(bar.isVisible());

    auto query = page;
    query.set_query("other"sv);
    view.load(query);
    VERIFY(QTest::qWaitFor([&] { return view.url() == query && !view.is_loading(); }));
    EXPECT(!bar.isVisible());

    view.traverse_the_history_by_delta(-1);
    VERIFY(QTest::qWaitFor([&] { return view.url() == fragment && !view.is_loading(); }));
    EXPECT(bar.isVisible());

    fragment.set_fragment("move"sv);
    view.load(fragment);
    auto other = URL::Parser::basic_parse("other.html?state"sv, page).release_value();
    VERIFY(QTest::qWaitFor([&] { return view.url() == other; }));
    EXPECT(bar.isVisible());
    set_new_tab_page(page);
    EXPECT(bar.isVisible());
    set_new_tab_page(URL::about_newtab());

    view.reload(WebView::BypassCache::No);
    VERIFY(QTest::qWaitFor([&] { return view.title() == "Other page"_utf16 && !view.is_loading(); }));
    EXPECT(!bar.isVisible());

    set_new_tab_page(other);
    EXPECT(bar.isVisible());
    set_new_tab_page(URL::about_newtab());
    EXPECT(!bar.isVisible());

    other.set_fragment("disguise"sv);
    view.load(other);
    VERIFY(QTest::qWaitFor([&] { return view.url() == page; }));
    EXPECT(!bar.isVisible());
    set_new_tab_page(page);
    EXPECT(!bar.isVisible());
    set_new_tab_page(URL::about_newtab());

    view.load(URL::about_newtab());
    VERIFY(QTest::qWaitFor([&] { return view.title() == "Extension new tab"_utf16 && !view.is_loading(); }));
    EXPECT(bar.isVisible());

    // The fragment of any other page may be what tells two of its views apart.
    auto custom = URL::Parser::basic_parse("data:text/html,Custom#home"sv).release_value();
    set_new_tab_page(custom);
    view.load(custom);
    VERIFY(QTest::qWaitFor([&] { return view.url() == custom && !view.is_loading(); }));
    EXPECT(bar.isVisible());
    custom.set_fragment("editor"sv);
    view.load(custom);
    VERIFY(QTest::qWaitFor([&] { return view.url() == custom; }));
    EXPECT(!bar.isVisible());
    set_new_tab_page(URL::about_newtab());

    auto& private_window = Application::the().open_new_window(WebView::IsPrivate::Yes);
    auto close_private_window = delete_after_test(private_window);
    VERIFY(QTest::qWaitFor([&] { return private_window.view().url() == URL::about_newtab(); }));
    EXPECT(private_window.bookmarks_bar().isVisible());
}

TEST_CASE(bookmarks_bar_follows_the_toolbar_in_full_screen)
{
    auto& settings = Application::settings();
    auto appearance = settings.appearance();
    auto tab_settings = settings.tab_settings();
    auto configured = settings.new_tab_page_url();
    auto delay = settings.config_variable_as_integer<int>(WebView::ConfigVariableID::VerticalTabsHoverExpandDelay);
    ScopeGuard restore([&] {
        QCursor::setPos(-1000, -1000);
        settings.set_config_variable(WebView::ConfigVariableID::VerticalTabsHoverExpandDelay, delay);
        set_new_tab_page(configured);
        settings.set_appearance(appearance);
        settings.set_tab_settings(tab_settings);
    });
    settings.set_config_variable(WebView::ConfigVariableID::VerticalTabsHoverExpandDelay, 0);
    set_new_tab_page(URL::about_blank());

    for (auto vertical_tabs : { false, true }) {
        auto new_tab_settings = tab_settings;
        new_tab_settings.vertical_tabs_enabled = vertical_tabs;
        settings.set_tab_settings(new_tab_settings);
        for (auto show : { WebView::ShowBookmarksBar::Always, WebView::ShowBookmarksBar::Never, WebView::ShowBookmarksBar::OnHover, WebView::ShowBookmarksBar::OnNewTabPage }) {
            QCursor::setPos(-1000, -1000);
            settings.set_appearance({ .show_bookmarks_bar = show });
            auto& window = Application::the().new_window({ URL::about_blank(), URL::about_blank() });
            auto close_window = delete_after_test(window);
            window.activate_tab(0);
            QCoreApplication::processEvents();

            auto expect_bar_with_toolbar = [&] {
                EXPECT(window.toolbar().isVisible());
                if (show == WebView::ShowBookmarksBar::OnHover) {
                    EXPECT(!window.bookmarks_bar().isVisible());
                    QPointF center = window.toolbar().rect().center();
                    QCursor::setPos(window.toolbar().mapToGlobal(center.toPoint()));
                    QEnterEvent enter(center, center, window.toolbar().mapToGlobal(center));
                    QApplication::sendEvent(&window.toolbar(), &enter);
                    EXPECT(QTest::qWaitFor([&] { return window.bookmarks_bar().isVisible(); }));
                    QCursor::setPos(-1000, -1000);
                    EXPECT(QTest::qWaitFor([&] { return !window.bookmarks_bar().isVisible(); }));
                    return;
                }
                EXPECT_EQ(window.bookmarks_bar().isVisible(), show != WebView::ShowBookmarksBar::Never);
            };
            auto expect_bar_across_tab_switch = [&] {
                expect_bar_with_toolbar();
                window.activate_tab(window.current_tab() == window.tab_at(0) ? 1 : 0);
                expect_bar_with_toolbar();
            };
            auto expect_no_bar_while_page_is_full_screen = [&] {
                window.fullscreen_mode().enter(window.current_tab());
                EXPECT(QTest::qWaitFor([&] { return window.isFullScreen(); }));
                EXPECT(!window.toolbar().isVisible());
                EXPECT(!window.bookmarks_bar().isVisible());
                window.fullscreen_mode().exit(FullscreenMode::ExitInitiatedBy::UI);
            };

            expect_bar_across_tab_switch();
            expect_no_bar_while_page_is_full_screen();
            EXPECT(QTest::qWaitFor([&] { return !window.isFullScreen(); }));
            expect_bar_across_tab_switch();

            window.showFullScreen();
            EXPECT(QTest::qWaitFor([&] { return window.isFullScreen(); }));
            expect_bar_across_tab_switch();
            expect_no_bar_while_page_is_full_screen();
            EXPECT(window.isFullScreen());
            expect_bar_across_tab_switch();

            window.showNormal();
            EXPECT(QTest::qWaitFor([&] { return !window.isFullScreen(); }));
            expect_bar_across_tab_switch();
        }
    }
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
        ui.app_display_update_check_result(WebView::UpdateCheckResult::Kind::UpdateAvailable, "1.2.3"_string, {}, WebView::InstallMethod::Manual, false, WebView::UpdateCheckTrigger::Automatic);
    });
#endif
    check_offer([&] { application.offer_restart_after_update(WebView::UpdateCheckTrigger::Automatic); });
    window->close();
    VERIFY(QTest::qWaitFor([&] { return !window; }));
}

#if defined(LADYBIRD_HAS_UPDATE_CHECK)
TEST_CASE(windows_update_offer_downloads_before_it_restarts)
{
    auto& application = Application::the();
    QPointer window = &application.new_window({});
    VERIFY(QTest::qWaitFor([&] { return window->isActiveWindow(); }));
    UpdateOfferObserver observer;
    observer.application_active = true;
    HubClientStub& ui = HubConnection::the();

    auto check_finds = [&](String version, WebView::UpdateCheckTrigger trigger, bool has_artifact = true) {
        ui.app_display_update_check_result(WebView::UpdateCheckResult::Kind::UpdateAvailable, move(version), {}, WebView::InstallMethod::Installer, has_artifact, trigger);
    };
    auto has_button = [&](QString const& label) {
        auto* popup = as_if<MessagePopover>(QApplication::activePopupWidget());
        VERIFY(popup);
        return any_of(popup->findChildren<QPushButton*>(), [&](auto* button) { return button->text() == label; });
    };
    auto click = [&](QString const& label) {
        auto* popup = as_if<MessagePopover>(QApplication::activePopupWidget());
        VERIFY(popup);
        for (auto* button : popup->findChildren<QPushButton*>()) {
            if (button->text() == label) {
                button->click();
                popup->close_immediately();
                return;
            }
        }
        VERIFY_NOT_REACHED();
    };

    check_finds("1.2.3"_string, WebView::UpdateCheckTrigger::Automatic, false);
    EXPECT(has_button("Download"));
    EXPECT(!has_button("Install update"));

    check_finds("1.2.3"_string, WebView::UpdateCheckTrigger::Automatic);
    EXPECT_EQ(application.update_button_label(), "Update");
    click("Install update");
    EXPECT_EQ(application.update_button_label(), "Downloading update");

    ui.app_finish_update_download("1.2.2"_string, WebView::UpdateDownloadResult::Ready, "other.exe"sv);
    EXPECT_EQ(application.update_button_label(), "Downloading update");

    ui.app_finish_update_download("1.2.3"_string, WebView::UpdateDownloadResult::Failed, {});
    EXPECT_EQ(application.update_button_label(), "Update");
    EXPECT(has_button("Go to downloads"));
    click("Try again");
    EXPECT_EQ(application.update_button_label(), "Downloading update");

    check_finds("1.2.3"_string, WebView::UpdateCheckTrigger::Automatic);
    EXPECT_EQ(application.update_button_label(), "Downloading update");
    EXPECT(!QApplication::activePopupWidget());

    ui.app_finish_update_download("1.2.3"_string, WebView::UpdateDownloadResult::Ready, "installer.exe"sv);
    EXPECT_EQ(application.update_button_label(), "Restart to update");
    click("Not now");

    check_finds("1.2.3"_string, WebView::UpdateCheckTrigger::UserInitiated, false);
    EXPECT_EQ(application.update_button_label(), "Update");
    EXPECT(has_button("Download"));
    check_finds("1.2.3"_string, WebView::UpdateCheckTrigger::UserInitiated);
    click("Install update");
    ui.app_finish_update_download("1.2.3"_string, WebView::UpdateDownloadResult::Ready, "installer.exe"sv);
    click("Not now");

    check_finds("1.2.3"_string, WebView::UpdateCheckTrigger::UserInitiated);
    EXPECT_EQ(application.update_button_label(), "Restart to update");
    click("Not now");

    check_finds("1.2.3"_string, WebView::UpdateCheckTrigger::UserInitiated);
    click("Restart");
    EXPECT(application.is_quit_in_progress());
    auto* update_button = window->findChild<QPushButton*>("LadybirdUpdateButton");
    VERIFY(update_button);
    EXPECT_EQ(update_button->text(), "Starting update…");
    EXPECT(!update_button->isEnabled());
    VERIFY(QTest::qWaitFor([&] { return !application.is_quit_in_progress(); }));
    EXPECT_EQ(update_button->text(), "Update");
    EXPECT(update_button->isEnabled());
    EXPECT(has_button("Go to downloads"));

    static bool was_ready = false;
    auto run_update_installer = exchange(application.run_update_installer, [](ByteString const&, StringView) -> ErrorOr<RunningUpdateInstaller> {
        return RunningUpdateInstaller {
            .waits_for_browser_to_end = [] { return was_ready = true; },
            .has_ended = [] { return was_ready; },
        };
    });
    check_finds("1.2.3"_string, WebView::UpdateCheckTrigger::UserInitiated);
    click("Install update");
    ui.app_finish_update_download("1.2.3"_string, WebView::UpdateDownloadResult::Ready, "installer.exe"sv);
    check_finds("1.2.3"_string, WebView::UpdateCheckTrigger::UserInitiated);
    click("Restart");
    VERIFY(QTest::qWaitFor([&] { return was_ready && !application.is_quit_in_progress(); }));
    EXPECT(window);
    EXPECT_EQ(application.update_button_label(), "Restart to update");
    EXPECT(has_button("Go to downloads"));
    application.run_update_installer = run_update_installer;

    ui.app_display_update_check_result(WebView::UpdateCheckResult::Kind::UpdateAvailable, "1.2.4"_string, {}, WebView::InstallMethod::AppImage, true, WebView::UpdateCheckTrigger::UserInitiated);
    click("Install update");
    ui.app_finish_update_download("1.2.4"_string, WebView::UpdateDownloadResult::NotVerified, {});
    EXPECT_EQ(application.update_button_label(), "Update");
    EXPECT(has_button("Go to downloads"));
    EXPECT(!has_button("Try again"));
    click("Not now");
    application.show_update_popover(*window);
    EXPECT(has_button("Download"));
    EXPECT(!has_button("Install update"));
    click("Skip version");

    check_finds("1.2.4"_string, WebView::UpdateCheckTrigger::Automatic);
    EXPECT_EQ(application.update_button_label(), "Update");
    ui.app_display_update_check_result(WebView::UpdateCheckResult::Kind::UpToDate, {}, {}, WebView::InstallMethod::Installer, false, WebView::UpdateCheckTrigger::UserInitiated);
    EXPECT(!application.update_button_label().has_value());
    click("OK");

    window->close();
    VERIFY(QTest::qWaitFor([&] { return !window; }));
}
#endif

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
    auto* message = notice->findChild<QLabel*>("LadybirdCardDialogText");
    VERIFY(message);
    EXPECT(message->text().contains("Allow unsigned extensions"));
    auto* dismiss_notice = notice->findChild<QPushButton*>("LadybirdCardDialogDismissButton");
    VERIFY(dismiss_notice);
    dismiss_notice->click();
    VERIFY(QTest::qWaitFor([&] { return !notice; }));

    settings.set_config_variable(allow_unsigned, true);
    auto prompt = ask_to_install();
    VERIFY(prompt);
    auto* confirmation = prompt->findChild<QCheckBox*>();
    auto* cancel = prompt->findChild<QPushButton*>("LadybirdCardDialogDismissButton");
    auto* accept = prompt->findChild<QPushButton*>("LadybirdCardDialogAcceptButton");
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
    show_extension_install_prompt(prompt, [](bool) { FAIL("Prompt was closed without acceptance"); });

    VERIFY(QTest::qWaitFor([] { return QApplication::activeModalWidget(); }));
    QPointer<QWidget> dialog = QApplication::activeModalWidget();
    auto* list = dialog->findChild<QScrollArea*>("LadybirdExtensionDialogList");
    auto* accept = dialog->findChild<QPushButton*>("LadybirdCardDialogAcceptButton");
    VERIFY(list && accept);
    EXPECT(dialog->height() <= window.screen()->availableGeometry().height());
    EXPECT(dialog->rect().contains(QRect(accept->mapTo(dialog, QPoint {}), accept->size())));
    EXPECT(list->verticalScrollBar()->maximum() > 0);

    dialog->close();
    VERIFY(QTest::qWaitFor([&] { return !dialog; }));
}

static constexpr auto slow_popup_extension_id = "slow-popup@extensions.tests.ladybird.org"sv;

// Puts the button of the extension in the toolbar of the window, and returns it once it is there.
static QToolButton* button_of_extension(BrowserWindow& window, StringView extension_id)
{
    auto find_button = [&]() -> QToolButton* {
        for (auto* button : window.findChildren<QToolButton*>()) {
            if (button->property("extensionId").toString() == qstring_from_ak_string(extension_id))
                return button;
        }
        return nullptr;
    };
    // The Hub tells of the buttons of extensions once the UI has started, which the main function of the browser tells it.
    HubConnection::the().async_ui_did_start();
    if (!QTest::qWaitFor([] { return !extension_actions().is_empty(); }))
        return nullptr;
    HubConnection::the().async_set_extension_pinned(MUST(String::from_utf8(extension_id)), true);
    if (!QTest::qWaitFor([&] { return find_button() != nullptr; }))
        return nullptr;
    return find_button();
}

static QToolButton* button_of_slow_popup(BrowserWindow& window)
{
    return button_of_extension(window, slow_popup_extension_id);
}

TEST_CASE(extension_toolbar_button_shows_its_svg_icon)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto* button = button_of_slow_popup(window);
    VERIFY(button);
    auto shows = [&](QColor color) {
        return QTest::qWaitFor([&] {
            auto image = button->icon().pixmap(16, 16).toImage();
            return !image.isNull() && image.pixelColor(image.rect().center()) == color;
        });
    };
    auto& appearance = SystemAppearance::the();
    appearance.apply_interface_theme(WebView::ThemePreference::Light);
    EXPECT(shows(QColor(0x11, 0x22, 0x44)));
    appearance.apply_interface_theme(WebView::ThemePreference::Dark);
    EXPECT(shows(QColor(0xff, 0xaa, 0xbb)));
    appearance.apply_interface_theme(WebView::ThemePreference::Light);
    EXPECT(shows(QColor(0x11, 0x22, 0x44)));

    // The toolbar still follows the interface theme when an extension only changes the frame.
    VERIFY(Theme::set_extension_colors(window, R"({"frame":[20,40,60,255]})"sv));
    SystemAppearance::notify_widgets_of_palette_change(&window);
    appearance.apply_interface_theme(WebView::ThemePreference::Dark);
    EXPECT(shows(QColor(0xff, 0xaa, 0xbb)));
    if (!Theme::has_increased_contrast())
        EXPECT_EQ(Theme::chrome(window).strip, QColor(20, 40, 60));
    appearance.apply_interface_theme(WebView::ThemePreference::System);

    // Simulate the appearance changing with only a native palette event, leaving Qt's color scheme alone.
    auto preference = Theme::desktop_prefers_dark();
    auto change_palette = [](Optional<bool> dark) {
        Theme::set_desktop_prefers_dark(dark);
        QEvent event(QEvent::ApplicationPaletteChange);
        QCoreApplication::sendEvent(qApp, &event);
    };
    change_palette(!Theme::is_dark());
    EXPECT_EQ(Theme::is_dark(window), Theme::is_dark());
    EXPECT_EQ(Theme::chrome(window).toolbar, Theme::chrome().toolbar);
    change_palette(preference);
}

static ExtensionPopover* extension_popover(BrowserWindow& window)
{
    for (auto* widget : window.findChildren<QWidget*>()) {
        if (auto* popover = as_if<ExtensionPopover>(widget))
            return popover;
    }
    return nullptr;
}

static QPointer<ExtensionPopover> open_popup_from_button(BrowserWindow& window, QToolButton& button)
{
    button.click();
    VERIFY(QTest::qWaitFor([&] { return extension_popover(window) != nullptr; }));
    return extension_popover(window);
}

TEST_CASE(extension_popup_is_at_its_button_as_it_is_shown)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    // NB: The activation of a window closes the popovers of the others.
    VERIFY(QTest::qWaitFor([&] { return QApplication::activeWindow() == &window; }));
    auto* button = button_of_slow_popup(window);
    VERIFY(button);

    auto popover = open_popup_from_button(window, *button);
    Optional<QPoint> position_as_shown;
    popover->on_visibility_change = [&](bool visible) {
        if (visible)
            position_as_shown = popover->pos();
    };
    VERIFY(QTest::qWaitFor([&] { return popover && popover->isVisible(); }));
    EXPECT(position_as_shown == popover->pos());

    popover->dismiss();
    EXPECT(QTest::qWaitFor([&] { return !popover; }));
}

TEST_CASE(extension_popup_is_shown_once_its_page_has_content_at_its_final_size)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto* button = button_of_slow_popup(window);
    VERIFY(button);

    auto popover = open_popup_from_button(window, *button);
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
    EXPECT(view->on_request_alert);
    EXPECT(view->on_request_confirm);
    EXPECT(view->on_request_prompt);
    EXPECT(view->on_request_color_picker);
    EXPECT(view->on_request_date_picker);
    EXPECT(view->on_request_file_picker);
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
    auto popover = open_popup_from_button(window, *button);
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

TEST_CASE(extension_popup_opens_even_if_no_frame_matches_its_viewport)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto* button = button_of_slow_popup(window);
    VERIFY(button);
    auto popover = open_popup_from_button(window, *button);
    auto* view = popover->findChild<WebContentView*>();
    VERIFY(view);

    HubClientStub& hub = HubConnection::the();
    bool requested_show = false;
    popover->on_size_change = [&] {
        if (view->size() != QSize(240, 100))
            return;
        view->set_system_visibility_state(Web::HTML::VisibilityState::Hidden);
        hub.extension_popup_resize(popover->view_id(), { 250, 110 });
        hub.extension_popup_show(popover->view_id());
        EXPECT(!popover->isVisible());
        requested_show = true;
    };
    VERIFY(QTest::qWaitFor([&] { return requested_show; }));
    EXPECT(QTest::qWaitFor([&] { return popover && popover->isVisible(); }, 2000));

    VERIFY(popover);
    popover->dismiss();
    EXPECT(QTest::qWaitFor([&] { return !popover; }));
    EXPECT(!button->isChecked());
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

TEST_CASE(extension_popup_scrolls_to_the_end_at_default_and_per_site_zoom)
{
    auto& settings = Application::settings();
    auto check_popup = [&](double default_zoom, double tab_zoom) {
        settings.apply_changes(ByteString::formatted(R"({{"content":{{"defaultZoomLevelFactor":{},"zoomPerHost":{{"blank":{}}}}}}})", default_zoom, tab_zoom));

        auto& window = Application::the().new_window({ URL::about_blank() });
        window.resize(560, 420);
        window.move(0, 0);
        auto* button = button_of_extension(window, "large-popup@extensions.tests.ladybird.org"sv);
        VERIFY(button);
        VERIFY(QTest::qWaitFor([&] { return window.isActiveWindow() && window.view().zoom_level() == tab_zoom; }));

        button->click();
        VERIFY(QTest::qWaitFor([&] { return extension_popover(window) != nullptr; }));
        QPointer popover = extension_popover(window);
        // The popover can show a picture of the card while it fades in. Qt sends the whole wheel gesture to the
        // widget under the pointer when it starts.
        VERIFY(QTest::qWaitFor([&] { return popover && popover->card().isVisible(); }));
        auto* view = popover->findChild<WebContentView*>();
        VERIFY(view);
        auto& card = popover->card();
        EXPECT(button->screen()->availableGeometry().contains(QRect(card.mapToGlobal(QPoint()), card.size())));
        EXPECT(view->width() <= 800);
        EXPECT_EQ(view->height(), 600);
        EXPECT_EQ(view->zoom_level(), 1.0);

        auto send_wheel = [&](Qt::ScrollPhase phase, QPoint pixel_delta) {
            auto global = view->mapToGlobal(view->rect().center());
            QWheelEvent wheel(window.windowHandle()->mapFromGlobal(global), global, pixel_delta, {}, Qt::NoButton, Qt::NoModifier, phase, false);
            QSpontaneKeyEvent::set_spontaneous(wheel);
            static_cast<QObject*>(window.windowHandle())->event(&wheel);
        };
        QTimer scroll;
        QObject::connect(&scroll, &QTimer::timeout, view, [&] { send_wheel(Qt::ScrollUpdate, { 0, -400 }); });
        send_wheel(Qt::ScrollBegin, {});
        scroll.start(100);
        EXPECT(QTest::qWaitFor([&] { return popover && view->title() == "Reached end"_utf16; }));
        scroll.stop();
        send_wheel(Qt::ScrollEnd, {});
        popover->dismiss();
        VERIFY(QTest::qWaitFor([&] { return !popover; }));
    };
    check_popup(1.0, 1.0);
    check_popup(1.0, 1.3);
    check_popup(1.3, 1.3);
    settings.apply_changes(R"({"content":{"defaultZoomLevelFactor":1,"zoomPerHost":{"blank":null}}})"sv);
}

TEST_CASE(link_menu_shows_copy_for_selected_link_text)
{
    auto& view = Application::the().new_window({ URL::about_blank() }).view();
    load_html(view, "<title>Selected link</title><a href=\"https://example.com/\" style=\"font-size: 64px\">link</a><script>getSelection().selectAllChildren(document.querySelector(\"a\"))</script>"sv);
    VERIFY(QTest::qWaitFor([&] { return view.title() == "Selected link"_utf16 && !view.is_loading(); }));

    // The menu runs a nested event loop, which the timer runs in.
    bool is_link_menu = false;
    bool shows_copy = false;
    QTimer find_menu;
    QObject::connect(&find_menu, &QTimer::timeout, [&] {
        auto* menu = qobject_cast<QMenu*>(QApplication::activePopupWidget());
        if (!menu)
            return;
        find_menu.stop();
        is_link_menu = menu->title() == "Link Context Menu";
        shows_copy = menu_shows(*menu, *Application::the().copy_selection_action());
        menu->close();
    });
    find_menu.start(10);

    QPoint position { 40, 40 };
    QMouseEvent press(QEvent::MouseButtonPress, position, view.mapToGlobal(position), Qt::RightButton, Qt::RightButton, Qt::NoModifier);
    send_input_from_user(view, press);
    QMouseEvent release(QEvent::MouseButtonRelease, position, view.mapToGlobal(position), Qt::RightButton, Qt::NoButton, Qt::NoModifier);
    send_input_from_user(view, release);
    VERIFY(QTest::qWaitFor([&] { return !find_menu.isActive(); }));
    EXPECT(is_link_menu);
    EXPECT(shows_copy);
}

TEST_CASE(vertical_text_cursor)
{
    auto x11_fallback = draw_vertical_text_cursor(2, true);
    EXPECT(x11_fallback.pixmap().size() == QSize(48, 48));
    EXPECT(x11_fallback.hotSpot() == QPoint(24, 24));
    EXPECT(draw_vertical_text_cursor(2, false).hotSpot() == QPoint(12, 12));
#if defined(AK_OS_LINUX) && !defined(AK_OS_ANDROID)
    if (auto native = system_vertical_text_cursor(1, true, 24); native.has_value()) {
        auto scaled = system_vertical_text_cursor(2, true, 24);
        VERIFY(scaled.has_value());
        EXPECT(scaled->pixmap().size() == native->pixmap().size());
        EXPECT(scaled->hotSpot() == native->hotSpot());
        EXPECT_EQ(scaled->pixmap().devicePixelRatio(), 2);
    }
#endif

    auto& view = Application::the().new_window({ URL::about_blank() }).view();
    load_html(view, "<title>Vertical cursor</title><style>html { cursor: vertical-text }</style>"sv);
    VERIFY(QTest::qWaitFor([&] { return view.title() == "Vertical cursor"_utf16 && !view.is_loading(); }));

    auto position = view.rect().center();
    QMouseEvent move(QEvent::MouseMove, position, view.mapToGlobal(position), Qt::NoButton, Qt::NoButton, Qt::NoModifier);
    send_input_from_user(view, move);
    if (!QTest::qWaitFor([&] { return view.cursor().shape() == Qt::BitmapCursor; })) {
        FAIL("Expected a bitmap cursor for vertical text");
        return;
    }
    auto cursor = view.cursor();
    auto pixmap = cursor.pixmap();
    EXPECT_EQ(pixmap.devicePixelRatio(), view.devicePixelRatioF());
#ifdef AK_OS_MACOS
    Test::check_vertical_text_cursor(cursor);
#else
    EXPECT(QRectF(QPointF(), pixmap.deviceIndependentSize()).contains(cursor.hotSpot()));
#endif
    auto bounds = QRegion(pixmap.mask()).boundingRect();
    EXPECT(bounds.width() > bounds.height());

    auto scale = view.device_pixel_ratio() == 1 ? 2 : 1;
    view.set_device_pixel_ratio(scale);
    EXPECT_EQ(view.cursor().pixmap().devicePixelRatio(), scale);
#ifdef AK_OS_MACOS
    Test::check_vertical_text_cursor(view.cursor());
#else
    VERIFY(QTest::qWaitFor([&] { return view.hasFocus(); }));
    view.on_pointer_lock_change(true, "example.com"_string);
    view.set_device_pixel_ratio(pixmap.devicePixelRatio());
    EXPECT_EQ(view.cursor().shape(), Qt::BlankCursor);
    view.on_pointer_lock_change(false, {});
    EXPECT_EQ(view.cursor().pixmap().devicePixelRatio(), pixmap.devicePixelRatio());

    view.on_pointer_lock_change(true, "example.com"_string);
    view.on_cursor_change(Gfx::StandardCursor::Hand);
    view.set_device_pixel_ratio(scale);
    view.on_pointer_lock_change(false, {});
    EXPECT_EQ(view.cursor().shape(), Qt::PointingHandCursor);
#endif

    for (auto zoom : { Gfx::StandardCursor::ZoomIn, Gfx::StandardCursor::ZoomOut }) {
        view.on_cursor_change(zoom);
        EXPECT_EQ(view.cursor().pixmap().devicePixelRatio(), view.device_pixel_ratio());
        auto new_scale = view.device_pixel_ratio() == 1 ? 2 : 1;
        view.set_device_pixel_ratio(new_scale);
        EXPECT_EQ(view.cursor().pixmap().devicePixelRatio(), new_scale);
    }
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
    load_html(view, R"~~~(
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

TEST_CASE(window_shortcut_with_two_tabs)
{
    auto& other_window = Application::the().new_window({ URL::about_blank() });
    auto cleanup_of_other_window = delete_after_test(other_window);
    auto& window = new_window_with_blank_tabs(2);
    auto cleanup = delete_after_test(window);
    window.activateWindow();
    VERIFY(QTest::qWaitFor([&] { return window.isActiveWindow(); }));
    auto& view = window.tab_at(0)->view();
    load_html(view, R"~~~(
        <!doctype html><title>Ready</title>
        <script>
            let keys = 0;
            addEventListener("keydown", () => {
                const end = performance.now() + 200;
                while (performance.now() < end);
                document.title = String(++keys);
            });
        </script>
    )~~~"sv);
    VERIFY(QTest::qWaitFor([&] { return view.title() == "Ready"_utf16 && !view.is_loading(); }));
    view.setFocus();
    VERIFY(view.hasFocus());

    size_t triggered = 0;
    QAction action;
    action.setShortcut(QKeySequence(Qt::CTRL | Qt::ALT | Qt::Key_X));
    QObject::connect(&action, &QAction::triggered, &window, [&] { ++triggered; });
    window.addAction(&action);

    send_key_event(view, QEvent::KeyPress, Qt::Key_X, Qt::ControlModifier | Qt::AltModifier);
    EXPECT(QTest::qWaitFor([&] { return triggered == 1; }));

    send_key_event(view, QEvent::KeyPress, Qt::Key_X, Qt::ControlModifier | Qt::AltModifier);
    window.activate_tab(1);
    VERIFY(QTest::qWaitFor([&] { return view.title() == "2"_utf16; }));
    QTest::qWait(200);
    EXPECT_EQ(triggered, 1u);

    window.activate_tab(0);
    view.setFocus();
    VERIFY(QTest::qWaitFor([&] { return window.isActiveWindow() && Application::the().active_view() == &view; }));
    Application::the().set_active_window(other_window);
    send_key_event(view, QEvent::KeyPress, Qt::Key_X, Qt::ControlModifier | Qt::AltModifier);
    VERIFY(QTest::qWaitFor([&] { return view.title() == "3"_utf16; }));
    QTest::qWait(200);
    EXPECT_EQ(triggered, 1u);
}

TEST_CASE(shortcuts_during_navigation)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto cleanup = delete_after_test(window);
    window.activateWindow();
    VERIFY(QTest::qWaitFor([&] { return window.isActiveWindow(); }));
    auto& view = window.view();
    load_html(view, R"~~~(
        <!doctype html><title>First</title>
        <script>
            addEventListener("keydown", () => {
                const end = performance.now() + 200;
                while (performance.now() < end);
            });
        </script>
    )~~~"sv);
    VERIFY(QTest::qWaitFor([&] { return view.title() == "First"_utf16 && !view.is_loading(); }));
    view.setFocus();
    VERIFY(view.hasFocus());

    size_t triggered = 0;
    QAction action;
    action.setShortcut(QKeySequence(Qt::CTRL | Qt::ALT | Qt::Key_X));
    QObject::connect(&action, &QAction::triggered, &window, [&] { ++triggered; });
    window.addAction(&action);

    send_key_event(view, QEvent::KeyPress, Qt::Key_A, Qt::NoModifier, "a");
    send_key_event(view, QEvent::KeyPress, Qt::Key_X, Qt::ControlModifier | Qt::AltModifier);
    load_html(view, "<!doctype html><title></title><script>document.title = `Second ${Math.random()}`;</script>"sv);
    QKeyEvent focus_location(QEvent::KeyPress, Qt::Key_L, Qt::ControlModifier);
    QApplication::sendEvent(&view, &focus_location);
    EXPECT(qobject_cast<QLineEdit*>(QApplication::focusWidget()));
    EXPECT(QTest::qWaitFor([&] { return view.title().starts_with(u"Second"sv) && !view.is_loading() && triggered == 1; }));

    auto title = view.title();
    size_t reloads_triggered = 0;
    QObject::connect(Application::the().reload_action(), &QAction::triggered, &window, [&] { ++reloads_triggered; });
    auto finish_handling_key_event = move(view.on_finish_handling_key_event);
    view.on_finish_handling_key_event = [&](Web::KeyEvent const& event) {
        const_cast<Web::KeyEvent&>(event).document_id = Web::HTML::CrossProcessId {};
        finish_handling_key_event(event);
    };
    view.setFocus();
    send_key_event(view, QEvent::KeyPress, Qt::Key_F5);
    EXPECT(QTest::qWaitFor([&] { return reloads_triggered == 1; }));
    view.on_finish_handling_key_event = move(finish_handling_key_event);
    QTest::qWait(500);
    EXPECT_EQ(view.title(), title);
    Application::the().reload_action()->trigger();
    EXPECT(QTest::qWaitFor([&] { return view.title().starts_with(u"Second"sv) && view.title() != title; }));
}

TEST_CASE(reload_shortcut_does_not_repeat)
{
    EXPECT(!Application::the().reload_action()->autoRepeat());
}

TEST_CASE(select_all_shortcut_after_page)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto cleanup = delete_after_test(window);
    window.activateWindow();
    VERIFY(QTest::qWaitFor([&] { return window.isActiveWindow(); }));
    auto& view = window.view();
    load_html(view, "<!doctype html><title>Ready</title><script>document.onselectionchange = () => document.title = String(getSelection()).trim();</script>Text"sv);
    VERIFY(QTest::qWaitFor([&] { return view.title() == "Ready"_utf16 && !view.is_loading(); }));
    view.setFocus();

    // The menu bar has the editing shortcuts, and only while it shows.
    auto& action = *Application::the().select_all_action();
    window.addAction(&action);
    size_t triggered = 0;
    QObject::connect(&action, &QAction::triggered, &window, [&] { ++triggered; });
    auto shortcut = action.shortcut()[0];
    QKeyEvent press(QEvent::KeyPress, shortcut.key(), shortcut.keyboardModifiers());
    Application::the().run_shortcut_after_page(view, press, Web::HTML::CrossProcessId {});
    EXPECT_EQ(triggered, 1u);
    QTest::qWait(200);
    EXPECT_EQ(view.title(), "Ready"_utf16);

    action.trigger();
    EXPECT(QTest::qWaitFor([&] { return view.title() == "Text"_utf16; }));
}

TEST_CASE(select_all_shortcut_in_extension_side_panel)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto cleanup = delete_after_test(window);
    window.resize(1100, 720);
    window.activateWindow();
    VERIFY(QTest::qWaitFor([&] { return window.isActiveWindow(); }));
    auto page = "<!doctype html><title>Ready</title><script>document.onselectionchange = () => document.title = String(getSelection()).trim();</script>Text"sv;
    auto& view = window.view();
    load_html(view, page);
    VERIFY(QTest::qWaitFor([&] { return view.title() == "Ready"_utf16 && !view.is_loading(); }));
    auto& panel = window.open_extension_side_panel({}, "example"_string);
    load_html(panel.view(), page);
    VERIFY(QTest::qWaitFor([&] { return panel.view().title() == "Ready"_utf16 && !panel.view().is_loading(); }));
    panel.view().setFocus();
    VERIFY(QTest::qWaitFor([&] { return panel.view().hasFocus(); }));

    Optional<Web::HTML::CrossProcessId> document_of_panel;
    auto finish_handling_key_event = move(panel.view().on_finish_handling_key_event);
    panel.view().on_finish_handling_key_event = [&](Web::KeyEvent const& event) { document_of_panel = event.document_id; };
    send_key_event(panel.view(), QEvent::KeyPress, Qt::Key_F8);
    VERIFY(QTest::qWaitFor([&] { return document_of_panel.has_value(); }));
    panel.view().on_finish_handling_key_event = move(finish_handling_key_event);

    auto& action = *Application::the().select_all_action();
    window.addAction(&action);
    auto shortcut = action.shortcut()[0];
    QKeyEvent press(QEvent::KeyPress, shortcut.key(), shortcut.keyboardModifiers());
    Application::the().run_shortcut_after_page(panel.view(), press, document_of_panel);
    EXPECT(QTest::qWaitFor([&] { return panel.view().title() == "Text"_utf16; }));
    QTest::qWait(200);
    EXPECT_EQ(view.title(), "Ready"_utf16);
    window.close_extension_side_panel(panel);
}

TEST_CASE(page_does_not_get_the_rest_of_a_key_press_that_closed_a_dialog)
{
    auto& store = Application::bookmark_store();
    auto folder = store.add_folder("Folder"_string).release_value();
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto& view = window.view();
    load_html(view, R"~~~(
        <title>Ready</title>
        <script>
            let events = [];
            for (const type of ["keydown", "keyup"]) {
                addEventListener(type, event => {
                    event.preventDefault();
                    events.push(`${type} ${event.key}`);
                    if (type === "keyup" && event.key === "a")
                        document.title = events.splice(0).join(", ");
                });
            }
        </script>
    )~~~"sv);
    VERIFY(QTest::qWaitFor([&] { return view.title() == "Ready"_utf16 && !view.is_loading(); }));
    window.activateWindow();
    view.setFocus();
    VERIFY(QTest::qWaitFor([&] { return view.hasFocus(); }));

    auto press_and_release_a_in_page = [&] {
        send_key_event(view, QEvent::KeyPress, Qt::Key_A, Qt::NoModifier, "a");
        send_key_event(view, QEvent::KeyRelease, Qt::Key_A, Qt::NoModifier, "a");
    };

    QWidget menu_parent;
    auto& menu = Application::bookmarks().create_context_menu(menu_parent, Bookmarks::ContextMenuType::Folder, folder, folder);
    for (auto* action : menu.actions()) {
        if (action->text().startsWith("Edit Folder"))
            action->trigger();
    }
    VERIFY(QTest::qWaitFor([] { return QApplication::activeModalWidget(); }));
    QPointer<QWidget> dialog = QApplication::activeModalWidget();
    auto* title = dialog->findChild<QLineEdit*>("LadybirdBookmarkDialogTitle");
    VERIFY(QTest::qWaitFor([&] { return QApplication::focusWidget() == title; }));

    // Return closes the dialog as it is pressed, so the page has the focus as it repeats and once it is released.
    send_key_event(*title, QEvent::KeyPress, Qt::Key_Return, Qt::NoModifier, "\r");
    VERIFY(QTest::qWaitFor([&] { return !dialog; }));
    window.activateWindow();
    view.setFocus();
    VERIFY(QTest::qWaitFor([&] { return view.hasFocus(); }));
    QKeyEvent repeated_press(QEvent::KeyPress, Qt::Key_Return, Qt::NoModifier, "\r", true);
    send_input_from_user(view, repeated_press);
    send_key_event(view, QEvent::KeyRelease, Qt::Key_Return, Qt::NoModifier, "\r");
    press_and_release_a_in_page();
    EXPECT(QTest::qWaitFor([&] { return view.title() == "keydown a, keyup a"_utf16; }));

    // The next press is the page's own.
    send_key_event(view, QEvent::KeyPress, Qt::Key_Return, Qt::NoModifier, "\r");
    send_key_event(view, QEvent::KeyRelease, Qt::Key_Return, Qt::NoModifier, "\r");
    press_and_release_a_in_page();
    EXPECT(QTest::qWaitFor([&] { return view.title() == "keydown Enter, keyup Enter, keydown a, keyup a"_utf16; }));

    // An input method can take a press for itself and leave the release to the page.
    send_key_event(view, QEvent::KeyRelease, Qt::Key_B, Qt::NoModifier, "b");
    press_and_release_a_in_page();
    EXPECT(QTest::qWaitFor([&] { return view.title() == "keyup b, keydown a, keyup a"_utf16; }));

    // Tab moves the focus into the page, and goes on through it while it is held.
    send_key_event(window, QEvent::KeyPress, Qt::Key_Tab, Qt::NoModifier, "\t");
    view.setFocus();
    QKeyEvent repeated_tab(QEvent::KeyPress, Qt::Key_Tab, Qt::NoModifier, "\t", true);
    send_input_from_user(view, repeated_tab);
    send_key_event(view, QEvent::KeyRelease, Qt::Key_Tab, Qt::NoModifier, "\t");
    press_and_release_a_in_page();
    EXPECT(QTest::qWaitFor([&] { return view.title() == "keydown Tab, keyup Tab, keydown a, keyup a"_utf16; }));

    // A key can type something else once it is released than when it was pressed, if Shift changed in between.
    auto send_digit_key = [](QWidget& widget, QEvent::Type type, bool with_shift) {
        static constexpr u32 scan_code = 10;
        static constexpr u32 virtual_key = 18;
        QKeyEvent event(type, with_shift ? Qt::Key_Exclam : Qt::Key_1, with_shift ? Qt::ShiftModifier : Qt::NoModifier, scan_code, virtual_key, 0, with_shift ? "!" : "1");
        send_input_from_user(widget, event);
    };
    send_digit_key(window, QEvent::KeyPress, true);
    send_digit_key(view, QEvent::KeyRelease, false);
    press_and_release_a_in_page();
    EXPECT(QTest::qWaitFor([&] { return view.title() == "keydown a, keyup a"_utf16; }));

    send_digit_key(window, QEvent::KeyPress, true);
    send_digit_key(window, QEvent::KeyRelease, false);
    send_digit_key(view, QEvent::KeyPress, false);
    send_digit_key(view, QEvent::KeyRelease, true);
    press_and_release_a_in_page();
    EXPECT(QTest::qWaitFor([&] { return view.title() == "keydown 1, keyup !, keydown a, keyup a"_utf16; }));

    store.remove_item(folder);
}

TEST_CASE(unhandled_external_address_without_search_keeps_the_current_page)
{
    auto& application = Application::the();
    application.external_url_handler_resolver_for_testing = [](URL::URL const&, auto callback) { callback(nullptr); };
    ScopeGuard restore_resolver = [&] { application.external_url_handler_resolver_for_testing = nullptr; };
    auto url = URL::Parser::basic_parse("data:text/html,<title>Ready</title>"sv).release_value();
    auto& window = application.new_window({ url });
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

    auto unthemed = notification()->grab().toImage();
    auto colors = R"({"toolbar":[255,255,255,255],"toolbar_field":[0,0,0,255],"toolbar_field_text":[255,255,255,255]})"sv;
    VERIFY(Theme::set_extension_colors(window, colors));
    SystemAppearance::notify_widgets_of_palette_change(&window);
    EXPECT(notification()->grab().toImage() == unthemed);

    auto* button = notification()->findChild<QPushButton*>();
    VERIFY(button);
    button->click();
    EXPECT(QTest::qWaitFor([&] { return window.view().url().serialize() == "about:settings#search"sv; }));
    EXPECT(!notification() || !notification()->isVisible());
    window.close();
}

TEST_CASE(going_back_within_a_document_dismisses_the_address_bar_error)
{
    auto& application = Application::the();
    application.external_url_handler_resolver_for_testing = [](URL::URL const&, auto callback) { callback(nullptr); };
    ScopeGuard restore_resolver = [&] { application.external_url_handler_resolver_for_testing = nullptr; };

    Test::PageServer server { [](StringView) { return Test::PageResponse { .body = "<title>Ready</title>"sv }; } };
    auto url = server.url("127.0.0.1"sv, "/"sv);
    auto& window = application.new_window({ url });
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

TEST_CASE(navigating_cancels_an_external_address_whose_application_is_looked_up)
{
    auto& application = Application::the();
    Vector<WebView::ExternalURLHandlerCallback> lookups;
    application.external_url_handler_resolver_for_testing = [&](URL::URL const&, auto callback) { lookups.append(move(callback)); };
    ScopeGuard restore_resolver = [&] { application.external_url_handler_resolver_for_testing = nullptr; };

    ByteString page;
    Test::PageServer server { [&](StringView path) {
        page = ByteString::formatted("<title>{}</title><script>onclick = () => location.href = '/second'</script>", path);
        return Test::PageResponse { .body = page };
    } };
    auto& window = application.new_window({ server.url("127.0.0.1"sv, "/first"sv) });
    auto& view = window.view();
    auto& tab = *window.current_tab();
    auto wait_for = [&](StringView path) {
        VERIFY(QTest::qWaitFor([&] { return view.url().serialize_path() == path && view.title() == Utf16String::from_utf8(path) && !view.is_loading(); }));
    };
    wait_for("/first"sv);
    auto go_to_second = [&] {
        tab.navigate(server.url("127.0.0.1"sv, "/second"sv));
        wait_for("/second"sv);
    };

    auto submit_address = [&] {
        tab.location_edit().on_navigation("example:address"_string, WebView::OmniboxExternalURL { *URL::Parser::basic_parse("example:address"sv), {} });
        VERIFY(lookups.size() == 1);
    };
    // Without an application or a search to fall back to, a request that is still wanted shows an error.
    auto shows_error_after_lookup = [&] {
        lookups.take_first()(nullptr);
        auto* notification = tab.findChild<QWidget*>("LadybirdNotificationBar");
        return notification && notification->isVisible();
    };

    go_to_second();
    submit_address();
    view.navigate_back_action().trigger();
    EXPECT(!shows_error_after_lookup());
    wait_for("/first"sv);

    submit_address();
    view.navigate_forward_action().trigger();
    EXPECT(!shows_error_after_lookup());
    wait_for("/second"sv);

    submit_address();
    application.reload_action()->trigger();
    EXPECT(!shows_error_after_lookup());
    wait_for("/second"sv);

    auto click = [&](Web::UIEvents::MouseButton button) {
        for (auto type : { Web::MouseEvent::Type::MouseDown, Web::MouseEvent::Type::MouseUp })
            view.enqueue_input_event(Web::MouseEvent { .type = type, .position = { 10, 10 }, .screen_position = {}, .button = button, .buttons = type == Web::MouseEvent::Type::MouseDown ? button : Web::UIEvents::MouseButton::None, .click_count = 1 });
    };
    submit_address();
    click(Web::UIEvents::MouseButton::Backward);
    wait_for("/first"sv);
    EXPECT(!shows_error_after_lookup());

    submit_address();
    click(Web::UIEvents::MouseButton::Primary);
    wait_for("/second"sv);
    EXPECT(shows_error_after_lookup());

    // The address is newer than the button press that the page has yet to answer.
    click(Web::UIEvents::MouseButton::Backward);
    submit_address();
    wait_for("/first"sv);
    EXPECT(shows_error_after_lookup());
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
    load_html(window->view(), "<title>Ready</title>"sv);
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
    VERIFY(popover);
    expect_canceled_popup_request(make<Messages::HubClient::ViewRequestConfirm>(popover->view_id(), page.url().origin(), "Continue?"_utf16), [](auto& reply) { return !reply.accepted(); });
    EXPECT(!popover->isVisible());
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
        ui.app_display_update_check_result(WebView::UpdateCheckResult::Kind::UpdateAvailable, "1.2.3"_string, {}, WebView::InstallMethod::Manual, false, WebView::UpdateCheckTrigger::UserInitiated);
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
    settings.apply_changes(R"({"newTabPageURL":"moz-extension://9c0f1e52-7f0b-4c55-a3f7-2f6f3d1b6c22/new-tab.html"})"sv);

    auto request = request_for_popup_window("about:blank"sv);
    request.urls.clear();
    EXPECT(is<BrowserWindow>(open_popup_window(request)));

    settings.apply_changes(ByteString::formatted(R"({{"newTabPageURL":"{}"}})", new_tab_page_url));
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
    auto set_in_use = [&](bool microphone, bool camera, Vector<ScreenCapture::SourceDescription> shared_display_sources = {}) {
        auto sharing_display = !shared_display_sources.is_empty();
        auto state = HubConnection::the().view_description(window->view().view_id());
        state.visible_tab_indicators.remove_all_matching([](auto indicator) {
            return indicator == WebView::TabIndicator::UsingMicrophone || indicator == WebView::TabIndicator::UsingCamera || indicator == WebView::TabIndicator::SharingDisplay;
        });
        if (microphone)
            state.visible_tab_indicators.append(WebView::TabIndicator::UsingMicrophone);
        if (camera)
            state.visible_tab_indicators.append(WebView::TabIndicator::UsingCamera);
        if (sharing_display)
            state.visible_tab_indicators.append(WebView::TabIndicator::SharingDisplay);
        state.shared_display_sources = move(shared_display_sources);
        window->view().set_state(move(state));
        window->view().on_tab_indicator_change(WebView::TabIndicator::UsingMicrophone, microphone);
        window->view().on_tab_indicator_change(WebView::TabIndicator::UsingCamera, camera);
        window->view().on_tab_indicator_change(WebView::TabIndicator::SharingDisplay, sharing_display);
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

    // It says what kind of display the page shares, and a monitor shows the windows on it too.
    ScreenCapture::SourceDescription window_source { .kind = ScreenCapture::SurfaceKind::Window, .label = "Inbox"_string };
    ScreenCapture::SourceDescription monitor_source { .kind = ScreenCapture::SurfaceKind::Monitor, .label = "Entire screen"_string };
    set_in_use(false, true, { window_source });
    EXPECT_EQ(shown_texts(), QStringList { QStringLiteral("Using your camera \u00B7 Sharing a window") });
    set_in_use(false, false, { window_source, monitor_source });
    EXPECT_EQ(shown_texts(), QStringList { "Sharing your screen" });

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
    load_html(window->view(), "<script>addEventListener('beforeunload', () => {}); document.title = 'Ready';</script>"sv);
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

    // The Hub can report a different document before Qt handles the navigation commit and withdraws the approval.
    load_html(window->view(), "<title>Next</title>"sv);
    VERIFY(QTest::qWaitFor([&] { return window->windowTitle() == "Next - Extension"; }));
    EXPECT(!window->is_window_close_approved());

    window->close();
    EXPECT(QTest::qWaitFor([&] { return !window; }));
}

static void close_after_page_replacement(auto window)
{
    VERIFY(window);
    ScopeGuard cleanup = [&] { delete window.data(); };
    load_html(window->view(), "<title>First</title>"sv);
    VERIFY(QTest::qWaitFor([&] { return window->windowTitle().startsWith("First"); }));

    Optional<bool> approved;
    window->request_close_preflight([&](bool answer) { approved = answer; });
    VERIFY(QTest::qWaitFor([&] { return approved == true; }));
    VERIFY(window->is_window_close_approved());

    // Query the Hub synchronously so the UI hasn't dispatched the navigation messages when the close arrives.
    load_html(window->view(), "<title>Second</title>"sv);
    QDeadlineTimer deadline(5000);
    while (window->is_window_close_approved())
        VERIFY(!deadline.hasExpired());
    EXPECT(window->windowTitle().startsWith("First"));
    window->close();
    EXPECT(QTest::qWaitFor([&] { return !window; }));
}

TEST_CASE(browser_window_closes_after_its_approved_page_is_replaced)
{
    close_after_page_replacement(QPointer { &new_window_with_blank_tabs(1) });
}

TEST_CASE(extension_window_closes_after_its_approved_page_is_replaced)
{
    close_after_page_replacement(open_extension_window());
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
    load_html(window->view(), "<script>alert('Hello'); document.title = 'Done';</script>"sv);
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

TEST_CASE(restored_tabs_replace_only_a_new_tab_page_that_may_go)
{
    auto original = Application::settings().new_tab_page_url();
    ScopeGuard restore([&] { set_new_tab_page(original); });
    set_new_tab_page(URL::about_newtab());

    auto& window = Application::the().open_new_window(WebView::IsPrivate::No);
    auto close_window = delete_after_test(window);
    VERIFY(QTest::qWaitFor([&] { return window.view().title() == "Extension new tab"_utf16 && !window.view().is_loading(); }));
    EXPECT(QTest::qWaitFor([&] { return window.only_new_tab_page() == window.current_tab(); }));

    press_key_in_page(window);
    EXPECT(QTest::qWaitFor([&] { return window.only_new_tab_page() == nullptr; }));

    auto& other_window = new_window_with_blank_tabs(1);
    auto close_other_window = delete_after_test(other_window);
    EXPECT_EQ(other_window.only_new_tab_page(), nullptr);
}

static constexpr auto page_that_asks_to_stay = R"~~~(
    <title>Draft</title>
    <script>
        addEventListener('beforeunload', event => event.preventDefault());
        addEventListener('keydown', event => document.title += event.key);
    </script>
)~~~"sv;

// Opens a window whose page asks the user before it goes, and adds each key press to its title.
static QPointer<ExtensionWindow> open_extension_window_that_asks_to_stay()
{
    auto window = open_extension_window();
    VERIFY(window);
    load_html(window->view(), page_that_asks_to_stay);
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
    load_html(window->view(), R"~~~(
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

// Runs a download while the window is the only one, as only the last window asks about downloads, and keeps the window
// open unless the test chooses otherwise.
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
                if (m_questions == 1 && on_question)
                    on_question(*question);
                else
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

    Function<void(QMessageBox&)> on_question;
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

        // Even after the page agrees, the user can still decline the extension's tabs.remove().
        WebView::WindowRequest remove;
        remove.kind = WebView::WindowRequest::Kind::RemoveTab;
        remove.view_id = window->view().view_id();
        EXPECT(do_window_request(remove).has_value());
        EXPECT_EQ(download.questions(), 2);
        VERIFY(window);
        press_key_in_page(*window);
        EXPECT(QTest::qWaitFor([&] { return window->windowTitle() == "Draftaaa - Extension"; }));
    }

    window->close();
    VERIFY(QTest::qWaitFor([&] { return dialog.type() == JavaScriptDialog::Type::BeforeUnload; }));
    dialog.accept();
    EXPECT(QTest::qWaitFor([&] { return !window; }));
}

static void check_closing_twice_with_download(QPointer<QWidget> window)
{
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

TEST_CASE(window_that_is_closed_twice_still_asks_about_a_download)
{
    auto& browser = new_window_with_blank_tabs(1);
    load_html(browser.view(), "<title>Ready</title>"sv);
    VERIFY(QTest::qWaitFor([&] { return browser.current_tab()->title() == "Ready" && !browser.view().needs_beforeunload_check(); }));
    check_closing_twice_with_download(&browser);

    auto extension = open_extension_window();
    VERIFY(extension);
    load_html(extension->view(), "<title>Ready</title>"sv);
    VERIFY(QTest::qWaitFor([&] { return extension->windowTitle() == "Ready - Extension" && !extension->view().needs_beforeunload_check(); }));
    check_closing_twice_with_download(extension);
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
    EXPECT(QTest::qWaitFor([&] { return !window; }, 10000));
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
    hub.async_extension_action_clicked(tab_id, MUST(String::from_utf8(slow_popup_extension_id)), WebView::ExtensionButton::Sidebar, 0, 0);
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
        load_html(view, "<script>document.title = [outerWidth, outerHeight, screenX, screenY].join(',')</script>"sv);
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

    panel.set_panel_size(800);
    EXPECT(QTest::qWaitFor([&] { return panel.width() == window.width() / 2 && window.view().width() == page_width - panel.width(); }));
    window.resize(900, 720);
    EXPECT(QTest::qWaitFor([&] { return panel.width() == window.width() / 2; }));
    panel.set_panel_size(100);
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

static DevToolsPane& open_developer_tools(BrowserWindow& window)
{
    window.current_tab()->request_devtools(Tab::DevToolsRequest::Toggle);
    auto* pane = window.current_tab()->devtools_pane();
    VERIFY(pane);
    VERIFY(QTest::qWaitFor([&] { return pane->is_ready(); }));
    return *pane;
}

TEST_CASE(developer_tools_shortcut_goes_to_the_page_first)
{
    auto& window = new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(window);
    VERIFY(QTest::qWaitFor([&] { return QApplication::activeWindow() == &window; }));
    auto& tab = *window.current_tab();
    load_html(tab.view(), R"~~~(<title>Ready</title><script>
        addEventListener("keydown", event => {
            event.preventDefault();
            document.title = event.key;
        }, { once: true });
    </script>)~~~"sv);
    VERIFY(QTest::qWaitFor([&] { return tab.view().title() == "Ready"_utf16 && !tab.view().is_loading(); }));
    auto page_size = tab.view().size();
    tab.view().setFocus();

    press_key_in_focused_widget(Qt::Key_F12);
    VERIFY(QTest::qWaitFor([&] { return tab.view().title() == "F12"_utf16; }));
    EXPECT(!tab.devtools_pane());

    press_key_in_focused_widget(Qt::Key_F12);
    VERIFY(QTest::qWaitFor([&] { return tab.devtools_pane() && tab.devtools_pane()->is_ready(); }));
    EXPECT(tab.devtools_pane()->isVisible());
    EXPECT(tab.devtools_pane()->has_focus());
    EXPECT(tab.view().height() < page_size.height());

    press_key_in_focused_widget(Qt::Key_F12);
    EXPECT(QTest::qWaitFor([&] { return !tab.devtools_pane(); }));
    EXPECT(tab.view().hasFocus());
    EXPECT(tab.view().size() == page_size);
}

TEST_CASE(developer_tools_follow_their_tab)
{
    auto& window = new_window_with_blank_tabs(2);
    auto cleanup = delete_after_test(window);
    window.resize(1100, 800);
    window.activate_tab(0);
    QCoreApplication::processEvents();
    auto page_size = window.view().size();
    QPointer pane = &open_developer_tools(window);
    EXPECT(pane->has_focus());

    window.activate_tab(1);
    EXPECT(!pane->isVisible());
    EXPECT(window.view().hasFocus());
    EXPECT(window.view().size() == page_size);

    window.activate_tab(0);
    EXPECT(pane->isVisible());
    EXPECT(pane->has_focus());
    EXPECT(window.view().size() != page_size);

    window.fullscreen_mode().enter(window.current_tab());
    EXPECT(!pane->isVisible());
    EXPECT(window.view().hasFocus());
    window.fullscreen_mode().exit(FullscreenMode::ExitInitiatedBy::UI);
    EXPECT(pane->isVisible());

    auto& destination = new_window_with_blank_tabs(1);
    auto cleanup_destination = delete_after_test(destination);
    window.move_tab_to_window(0, destination, 1);
    EXPECT(destination.isAncestorOf(pane));
    EXPECT(pane->isVisible());
    EXPECT(window.view().size() == page_size);

    destination.close_tab_without_keeping_it(1);
    EXPECT(QTest::qWaitFor([&] { return !pane; }));
}

TEST_CASE(developer_tools_leave_the_page_some_room)
{
    auto& window = new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(window);
    window.resize(1100, 800);
    auto& pane = open_developer_tools(window);
    DevToolsPane::set_side_of_all(DockSide::Right);
    pane.set_panel_size(2000);
    EXPECT(QTest::qWaitFor([&] { return pane.width() > pane.height() && window.view().width() == 120; }));
    EXPECT_EQ(window.width(), 1100);
    window.resize(800, 800);
    EXPECT(QTest::qWaitFor([&] { return window.view().width() == 120; }));
    EXPECT_EQ(window.width(), 800);

    DevToolsPane::set_side_of_all(DockSide::Left);
    EXPECT(pane.mapTo(&window, QPoint {}).x() < window.view().mapTo(&window, QPoint {}).x());
    DevToolsPane::set_side_of_all(DockSide::Bottom);
    EXPECT(pane.mapTo(&window, QPoint {}).y() > window.view().mapTo(&window, QPoint {}).y());
}

TEST_CASE(developer_tools_outlive_their_own_crash_and_that_of_the_page)
{
    auto& window = new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(window);
    auto& view = window.view();
    load_html(view, "<title>Page</title>"sv);
    VERIFY(QTest::qWaitFor([&] { return view.title() == "Page"_utf16 && !view.is_loading(); }));
    auto& pane = open_developer_tools(window);

    auto pid = pane.view()->web_content_pid();
    VERIFY(pid > 0);
    EXPECT_NE(pid, view.web_content_pid());
    TRY_OR_FAIL(Core::Process::terminate_process(pid, Core::Process::TerminationMode::Forceful));
    VERIFY(QTest::qWaitFor([&] { return !pane.view(); }));
    EXPECT(pane.isVisible());
    EXPECT(pane.has_focus());
    EXPECT(!view.crash_overlay_active());
    press_key_in_focused_widget(Qt::Key_Space);
    QKeyEvent release(QEvent::KeyRelease, Qt::Key_Space, Qt::NoModifier);
    QApplication::sendEvent(QApplication::focusWidget(), &release);
    VERIFY(QTest::qWaitFor([&] { return pane.is_ready(); }));
    EXPECT(pane.has_focus());

    pid = view.web_content_pid();
    VERIFY(pid > 0);
    TRY_OR_FAIL(Core::Process::terminate_process(pid, Core::Process::TerminationMode::Forceful));
    VERIFY(QTest::qWaitFor([&] { return view.crash_overlay_active(); }));
    EXPECT(pane.isVisible());
    EXPECT(pane.view());
}

// The developer tools open in a window of their own until the end of the test.
struct DeveloperToolsInWindow {
    DeveloperToolsInWindow() { DevToolsPane::move_all_to_windows(); }
    ~DeveloperToolsInWindow() { DevToolsPane::set_side_of_all(DockSide::Bottom); }
};

TEST_CASE(developer_tools_move_to_a_window_and_back_as_they_are)
{
    // NB: The offscreen platform plugin of Qt hangs as a window goes that once showed a native widget, if the window that
    //     showed it last went before. So the window that gets the tab outlives the other one.
    auto& destination = new_window_with_blank_tabs(1);
    auto cleanup_destination = delete_after_test(destination);
    auto& window = new_window_with_blank_tabs(2);
    auto cleanup = delete_after_test(window);
    window.resize(1100, 800);
    window.activate_tab(0);
    QCoreApplication::processEvents();
    auto page_size = window.view().size();
    auto& tab = *window.current_tab();
    auto& pane = open_developer_tools(window);
    auto docked_size = pane.size();
    auto* view = pane.view();
    auto pid = view->web_content_pid();

    DeveloperToolsInWindow in_window;
    QPointer tools_window = pane.window();
    EXPECT(tools_window != &window);
    EXPECT(tools_window->isVisible());
    EXPECT(window.view().size() == page_size);

    // The tab can go to the background, and its page take the whole browser window.
    window.activate_tab(1);
    EXPECT(pane.isVisible());
    window.activate_tab(0);
    window.fullscreen_mode().enter(&tab);
    EXPECT(pane.isVisible());
    window.fullscreen_mode().exit(FullscreenMode::ExitInitiatedBy::UI);

    window.move_tab_to_window(0, destination, 1);
    EXPECT(pane.window() == tools_window);
    EXPECT(pane.isVisible());

    DevToolsPane::set_side_of_all(DockSide::Bottom);
    EXPECT(destination.isAncestorOf(&pane));
    EXPECT(pane.isVisible());
    EXPECT_EQ(pane.height(), docked_size.height());
    EXPECT(QTest::qWaitFor([&] { return !tools_window; }));
    EXPECT_EQ(pane.view(), view);
    EXPECT_EQ(view->web_content_pid(), pid);
}

TEST_CASE(developer_tools_window_closes_with_its_tab)
{
    DeveloperToolsInWindow in_window;
    auto& window = new_window_with_blank_tabs(2);
    auto cleanup = delete_after_test(window);
    window.activate_tab(0);
    QPointer pane = &open_developer_tools(window);
    QPointer tools_window = pane->window();
    VERIFY(QTest::qWaitFor([&] { return QApplication::activeWindow() == tools_window; }));
    EXPECT_EQ(Application::the().active_tab(), window.current_tab());

    // The actions no longer find the tab that is about to go.
    auto* tab = window.current_tab();
    window.close_tab_without_keeping_it(0);
    EXPECT(!tools_window->isVisible());
    EXPECT(Application::the().active_tab() != tab);
    EXPECT(QTest::qWaitFor([&] { return !pane && !tools_window; }));

    // Closing the window closes the tools alone.
    pane = &open_developer_tools(window);
    tools_window = pane->window();
    tools_window->close();
    EXPECT(!window.current_tab()->devtools_pane());
    EXPECT(QTest::qWaitFor([&] { return !pane && !tools_window; }));
    EXPECT(window.isVisible());
}

TEST_CASE(developer_tools_window_closes_with_the_browser_window)
{
    DeveloperToolsInWindow in_window;
    auto& other_window = new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(other_window);
    QPointer window = &new_window_with_blank_tabs(1);
    QPointer pane = &open_developer_tools(*window);
    QPointer tools_window = pane->window();
    EXPECT(!tools_window->testAttribute(Qt::WA_QuitOnClose));

    window->close();
    EXPECT(QTest::qWaitFor([&] { return !window && !pane && !tools_window; }));
    EXPECT(other_window.isVisible());
}

TEST_CASE(developer_tools_window_comes_to_the_front_for_a_pause_and_not_for_its_page)
{
    DeveloperToolsInWindow in_window;
    auto& window = new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(window);
    auto& view = window.view();
    load_html(view, R"~~~(<title>Ready</title><script>
        addEventListener("keydown", () => { debugger });
    </script>)~~~"sv);
    VERIFY(QTest::qWaitFor([&] { return view.title() == "Ready"_utf16 && !view.is_loading(); }));
    auto& pane = open_developer_tools(window);
    auto* tools_window = pane.window();
    VERIFY(QTest::qWaitFor([&] { return QApplication::activeWindow() == tools_window; }));

    u64 web_ui_id = 1;
    while (DevToolsPane::for_page(web_ui_id) != &pane)
        ++web_ui_id;
    window.current_tab()->activate_with_window();
    VERIFY(QTest::qWaitFor([&] { return QApplication::activeWindow() == &window; }));
    Application::web_ui_pages().page_received_message(web_ui_id, "bring-to-front"_string, {});
    QCoreApplication::processEvents();
    EXPECT_EQ(QApplication::activeWindow(), &window);

    view.setFocus();
    press_key_in_focused_widget(Qt::Key_A);
    EXPECT(QTest::qWaitFor([&] { return QApplication::activeWindow() == tools_window; }));
}

TEST_CASE(developer_tools_of_a_private_window_leave_no_geometry_in_the_settings)
{
    auto& window = Application::the().open_new_window(WebView::IsPrivate::Yes);
    auto cleanup = delete_after_test(window);
    VERIFY(QTest::qWaitFor([&] { return window.view().url() == URL::about_newtab() && !window.view().is_loading(); }));
    auto& pane = open_developer_tools(window);

    auto const& settings = Application::settings();
    auto docked_size = settings.tab_settings().devtools_height;
    auto* handle = pane.childAt(10, 1);
    VERIFY(handle);
    EXPECT_EQ(handle->height(), 4);
    auto start = handle->mapToGlobal(QPoint { 10, 1 });
    auto drag = [&](QEvent::Type type, QPoint position, Qt::MouseButton button, Qt::MouseButtons buttons) {
        QMouseEvent event(type, handle->mapFromGlobal(position), position, button, buttons, Qt::NoModifier);
        QCoreApplication::sendEvent(handle, &event);
    };
    auto height = pane.height();
    auto end = start - QPoint { 0, 40 };
    drag(QEvent::MouseButtonPress, start, Qt::LeftButton, Qt::LeftButton);
    drag(QEvent::MouseMove, end, Qt::NoButton, Qt::LeftButton);
    drag(QEvent::MouseButtonRelease, end, Qt::LeftButton, Qt::NoButton);
    EXPECT_EQ(pane.height(), height + 40);
    EXPECT(settings.tab_settings().devtools_height == docked_size);

    DeveloperToolsInWindow in_window;
    auto saved_size = settings.devtools_window_settings().size;
    pane.window()->resize(saved_size.width() + 50, saved_size.height() + 50);
    pane.window()->close();
    EXPECT(settings.devtools_window_settings().size == saved_size);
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
            auto icon = icon_of_extension_action({ .icon = bitmap->to_shareable_bitmap() }, Qt::white);
            auto before = icon.pixmap(QSize { 48, 48 }, 1.0).toImage().copy();
            EXPECT(!before.isNull());

            fill(*bitmap, Gfx::Color::Red);
            EXPECT(icon.pixmap(QSize { 48, 48 }, 1.0).toImage() == before);
        }
    }
}

TEST_CASE(extension_badge_text_contrasts_with_the_badge)
{
    QPalette palette;
    palette.setColor(QPalette::Highlight, Qt::yellow);
    palette.setColor(QPalette::HighlightedText, Qt::red);
    auto badge = [&](Optional<Gfx::Color> background, Optional<Gfx::Color> text) {
        Hub::ExtensionActionState state { .badge_text = "8"_string, .badge_background_color = background, .badge_text_color = text };
        return icon_with_extension_badge({}, state, 200, palette).pixmap(QSize { 200, 200 }, 1.0).toImage();
    };
    auto shows = [](QImage const& image, QColor color) {
        for (int y = 0; y < image.height(); ++y) {
            for (int x = 0; x < image.width(); ++x) {
                if (image.pixelColor(x, y) == color)
                    return true;
            }
        }
        return false;
    };

    struct Case {
        Optional<Gfx::Color> background;
        QColor shown_background;
        QColor shown_text;
    };
    for (auto const& test : {
             Case { Gfx::Color(0x29, 0x4e, 0x5f), QColor(0x29, 0x4e, 0x5f), Qt::white },
             Case { Gfx::Color(0xf0, 0xf0, 0x00), QColor(0xf0, 0xf0, 0x00), Qt::black },
             Case { Gfx::Color(0x75, 0x75, 0x75), QColor(0x75, 0x75, 0x75), Qt::white },
             Case { Gfx::Color(0x76, 0x76, 0x76), QColor(0x76, 0x76, 0x76), Qt::black },
             Case { Gfx::Color(0xff, 0xff, 0xff, 0x40), Qt::white, Qt::black },
             Case { Gfx::Color(0x29, 0x4e, 0x5f, 0x80), QColor(0x29, 0x4e, 0x5f), Qt::white },
             Case { Gfx::Color(0, 0, 0, 0), Qt::yellow, Qt::black },
             Case { {}, Qt::yellow, Qt::black },
         }) {
        auto image = badge(test.background, {});
        EXPECT(shows(image, test.shown_background));
        EXPECT(shows(image, test.shown_text));
        EXPECT(!shows(image, Qt::red));
    }
    EXPECT(shows(badge(Gfx::Color(0x29, 0x4e, 0x5f), Gfx::Color(0, 0xff, 0)), Qt::green));
}

TEST_CASE(extension_icon_for_a_dark_surface)
{
    auto bitmap_of = [](Gfx::Color color) {
        auto bitmap = MUST(Gfx::Bitmap::create_shareable(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, { 32, 32 }));
        for (int y = 0; y < bitmap->height(); ++y) {
            for (int x = 0; x < bitmap->width(); ++x)
                bitmap->set_pixel(x, y, color);
        }
        return bitmap->to_shareable_bitmap();
    };
    auto color_of = [](QIcon const& icon) { return icon.pixmap(QSize { 32, 32 }, 1.0).toImage().pixelColor(16, 16); };
    Hub::ExtensionActionState state { .icon = bitmap_of(Gfx::Color::Red), .dark_icon = bitmap_of(Gfx::Color::Blue) };
    EXPECT(color_of(icon_of_extension_action(state, Qt::white)) == QColor(Qt::red));
    EXPECT(color_of(icon_of_extension_action(state, Qt::black)) == QColor(Qt::blue));
    EXPECT(color_of(icon_of_extension_action(state, QColor(0xf0, 0xf0, 0x00))) == QColor(Qt::red));
    EXPECT(color_of(icon_of_extension_action(state, QColor(0x60, 0x60, 0xff))) == QColor(Qt::blue));
    state.dark_icon.clear();
    EXPECT(color_of(icon_of_extension_action(state, Qt::black)) == QColor(Qt::red));
}

TEST_CASE(extension_side_panel_header_in_a_private_window_has_the_icon_for_its_own_color)
{
    auto bitmap_of = [](Gfx::Color color) {
        auto bitmap = MUST(Gfx::Bitmap::create_shareable(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, { 1, 1 }));
        bitmap->set_pixel(0, 0, color);
        return bitmap->to_shareable_bitmap();
    };
    set_extension_actions({ { .extension_id = "example"_string, .state = { .icon = bitmap_of(Gfx::Color::Red), .dark_icon = bitmap_of(Gfx::Color::Blue) }, .button = WebView::ExtensionButton::Sidebar } }, true);
    auto& window = Application::the().open_new_window(WebView::IsPrivate::Yes);
    auto close_window = delete_after_test(window);

    auto& panel = window.open_extension_side_panel({}, "example"_string);
    auto* icon = panel.findChild<QLabel*>()->parentWidget()->findChild<QToolButton*>();

    // A private window's chrome is dark, whatever the palette of the window is.
    for (auto surface : { Qt::white, Qt::black }) {
        auto palette = window.palette();
        palette.setColor(QPalette::Window, surface);
        window.setPalette(palette);
        EXPECT(icon->parentWidget()->palette().color(QPalette::Window) == Theme::chrome(window).toolbar);
        EXPECT(icon->icon().pixmap(QSize { 1, 1 }, 1.0).toImage().pixelColor(0, 0) == QColor(Qt::blue));
    }
    window.close_extension_side_panel(panel);
    set_extension_actions({}, false);
}

// The offscreen platform keeps Qt's light palette whatever color scheme is asked for, as some platform themes do.
TEST_CASE(extension_surfaces_follow_the_interface_theme_even_where_qt_keeps_a_light_palette)
{
    auto& appearance = SystemAppearance::the();
    ScopeGuard restore_theme = [&] { appearance.apply_interface_theme(WebView::ThemePreference::System); };

    auto& window = Application::the().new_window({ URL::about_blank() });
    auto cleanup = delete_after_test(window);
    auto& panel = window.open_extension_side_panel({}, "example"_string);
    auto* title = panel.findChild<QLabel*>();
    auto extension_window = open_extension_window();
    VERIFY(extension_window);

    auto color = [](QWidget const& widget, QPalette::ColorRole role) { return widget.palette().color(role); };
    for (auto theme : { WebView::ThemePreference::Light, WebView::ThemePreference::Dark, WebView::ThemePreference::Light }) {
        appearance.apply_interface_theme(theme);
        auto dark = theme == WebView::ThemePreference::Dark;

        EXPECT_EQ(color(*title->parentWidget(), QPalette::Window), Theme::chrome(window).toolbar);
        EXPECT_EQ(color(*title, QPalette::WindowText).lightness() > 128, dark);

        for (auto* label : extension_window->findChildren<QLabel*>(Qt::FindDirectChildrenOnly)) {
            EXPECT_EQ(color(*label, QPalette::Window).lightness() < 128, dark);
            EXPECT_EQ(color(*label, QPalette::WindowText).lightness() > 128, dark);
        }
        // The palette of the view reaches the page.
        EXPECT_EQ(color(extension_window->view(), QPalette::Window), QApplication::palette().color(QPalette::Window));
    }

    window.close_extension_side_panel(panel);
    extension_window->close();
    EXPECT(QTest::qWaitFor([&] { return !extension_window; }));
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
        .button = WebView::ExtensionButton::Sidebar,
        .secondary = true,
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
    sidebar.secondary = false;
    sidebar.state.title = "Updated"_string;
    set_extension_actions({ sidebar }, true);
    window.update_extension_side_panel_header();
    EXPECT(title->text() == "Updated");
    window.close_extension_side_panel(panel);
    set_extension_actions({}, false);
}

TEST_CASE(fractional_scale_preserves_the_widget_size_in_the_hub)
{
    BrowserWindow window({ URL::about_blank() });
    auto& view = window.view();
    view.resize(803, 603);
    view.set_device_pixel_ratio(1.25);

    auto page = HubConnection::the().view_page_description(view.view_id());
    EXPECT_EQ(page.device_pixel_ratio(), 1.25);
    EXPECT_EQ(page.viewport_size(), Gfx::IntSize(803, 603));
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
    EXPECT(!hub.view_keep_state_for_discarding(id, 0).has_value());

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
    EXPECT(hub.extension_button_menu_items(id, 1, "missing"_string, WebView::ExtensionButton::Action).is_empty());
    EXPECT(!hub.view_session_history_snapshot(id).has_value());
    EXPECT(!hub.view_needs_beforeunload_check(id));
    EXPECT(!hub.view_history_step_at_delta(id, 0).has_value());
    EXPECT(!hub.view_keep_state_for_discarding(id, 0).has_value());
}

TEST_CASE(hub_rejects_unknown_suggestion_engines_and_unrelated_report_destinations)
{
    auto& hub = HubConnection::the();
    size_t errors = 0;
    auto expect_error = [&] {
        return [&](Hub::RequestResponse response) {
            EXPECT(response.had_network_error);
            EXPECT(!response.response_code.has_value());
            EXPECT(response.headers.is_empty());
            EXPECT(response.body.is_empty());
            ++errors;
        };
    };
    auto cancel_suggestions = hub.fetch_search_suggestions("Unknown search engine"_string, "test"_string, WebView::IsPrivate::Yes, expect_error());
    auto cancel_report = hub.post_report(URL::about_blank(), {}, {}, expect_error());
    EXPECT(QTest::qWaitFor([&] { return errors == 2; }));
    cancel_suggestions();
    cancel_report();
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
    auto engine_name = "Local suggestions"_string;
    Application::settings().apply_changes(ByteString::formatted(R"({{"searchEngine":{{"custom":[{{"name":"{}","url":"{}","suggestionsUrl":"{}"}}]}}}})", engine_name, url, url));

    auto& hub = HubConnection::the();
    auto cancel_held = hub.fetch_search_suggestions(engine_name, "hold"_string, WebView::IsPrivate::No, [](auto) { FAIL("Cancelled request received a response"); });
    EXPECT(QTest::qWaitFor([&] { return holding_request; }));
    cancel_held();
    EXPECT(QTest::qWaitFor([&] { return server.held_requests_were_cancelled(); }));

    bool received = false;
    auto cancel = hub.fetch_search_suggestions(engine_name, "a b"_string, WebView::IsPrivate::No, [&](auto response) {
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
    cancel();
    Application::settings().apply_changes(R"({"searchEngine":{"custom":[]}})"sv);
}

static QPointer<JavaScriptDialog> load_page_that_asks_to_stay(BrowserWindow& window, int index)
{
    window.activate_tab(index);
    auto* tab = window.current_tab();
    load_html(tab->view(), page_that_asks_to_stay);
    VERIFY(QTest::qWaitFor([&] { return tab->title() == "Draft"; }));
    press_key_in_page(window);
    VERIFY(QTest::qWaitFor([&] { return tab->title() == "Drafta"; }));
    return &dialog_of_page(window);
}

static void wait_for_close_prompt(QPointer<JavaScriptDialog> const& dialog)
{
    VERIFY(QTest::qWaitFor([&] { return dialog && dialog->type() == JavaScriptDialog::Type::BeforeUnload; }));
}

static void close_approved_window_during_quit(bool cancel_before_close_finishes)
{
    QPointer window = &new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(*window);
    auto prompt = load_page_that_asks_to_stay(*window, 0);
    auto other = open_extension_window_that_asks_to_stay();
    ScopeGuard cleanup_other = [&] { delete other.data(); };
    auto& other_prompt = dialog_of_page(*other);

    Application::the().quit();
    wait_for_close_prompt(prompt);
    prompt->accept();
    wait_for_close_prompt(&other_prompt);
    VERIFY(window->is_window_close_approved());
    window->close();
    if (!cancel_before_close_finishes)
        EXPECT(QTest::qWaitFor([&] { return !window; }));
    EXPECT(Application::the().is_quit_in_progress());
    other_prompt.dismiss();
    EXPECT(QTest::qWaitFor([&] { return !Application::the().is_quit_in_progress(); }));
    EXPECT(QTest::qWaitFor([&] { return !window; }));
    EXPECT(other && other->isVisible());
}

TEST_CASE(an_approved_window_closes_while_quit_asks_another_window)
{
    close_approved_window_during_quit(false);
}

TEST_CASE(canceling_quit_keeps_an_individual_window_close)
{
    close_approved_window_during_quit(true);
}

TEST_CASE(closing_an_approved_window_checks_a_new_frame)
{
    auto window = open_extension_window();
    VERIFY(window);
    ScopeGuard cleanup = [&] { delete window.data(); };
    load_html(window->view(), R"~~~(
        <title>First</title>
        <script>
            addEventListener('keydown', () => {
                const frame = document.createElement('iframe');
                document.body.append(frame);
                window.onbeforeunload = event => event.preventDefault();
                document.title = 'Added';
            });
        </script>
    )~~~"sv);
    VERIFY(QTest::qWaitFor([&] { return window->windowTitle() == "First - Extension"; }));
    Optional<bool> approved;
    window->request_close_preflight([&](bool answer) { approved = answer; });
    VERIFY(QTest::qWaitFor([&] { return approved == true; }));
    press_key_in_page(*window);
    VERIFY(QTest::qWaitFor([&] { return window->windowTitle() == "Added - Extension" && !window->is_window_close_approved(); }));
    auto& prompt = dialog_of_page(*window);
    window->close();
    EXPECT(QTest::qWaitFor([&] { return !window || prompt.type() == JavaScriptDialog::Type::BeforeUnload; }));
    EXPECT(window && prompt.type() == JavaScriptDialog::Type::BeforeUnload);
    if (window)
        prompt.dismiss();
}

TEST_CASE(a_pending_navigation_does_not_discard_the_answer_to_a_window_close)
{
    Test::PageServer server { [](StringView) {
        return Test::PageResponse { .body = "<title>Next</title>"sv, .hold = true };
    } };
    QPointer window = &new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(*window);
    load_html(window->view(), R"~~~(
        <title>Ready</title>
        <script>
            addEventListener('keydown', () => {
                window.onbeforeunload = event => event.preventDefault();
                document.title = 'Edited';
            });
        </script>
    )~~~"sv);
    VERIFY(QTest::qWaitFor([&] { return window->current_tab()->title() == "Ready"; }));
    window->view().load(server.url("127.0.0.1"sv, "/"sv));
    VERIFY(QTest::qWaitFor([&] { return server.holds_a_response(); }));
    press_key_in_page(*window);
    VERIFY(QTest::qWaitFor([&] { return window->current_tab()->title() == "Edited" && window->view().needs_beforeunload_check(); }));
    QPointer prompt = &dialog_of_page(*window);
    window->close();
    wait_for_close_prompt(prompt);
    server.send_held_responses();
    prompt->accept();
    EXPECT(QTest::qWaitFor([&] { return !window; }));
}

TEST_CASE(a_replacement_in_an_approved_tab_cannot_veto_the_window_close)
{
    QPointer window = &new_window_with_blank_tabs(2);
    auto cleanup = delete_after_test(*window);
    auto prompt = load_page_that_asks_to_stay(*window, 1);
    window->activate_tab(0);
    load_html(window->view(), "<title>First</title>"sv);
    VERIFY(QTest::qWaitFor([&] { return window->current_tab()->title() == "First"; }));
    window->close();
    wait_for_close_prompt(prompt);
    auto replacement = load_page_that_asks_to_stay(*window, 0);
    window->activate_tab(1);
    EXPECT(prompt->type() == JavaScriptDialog::Type::BeforeUnload);
    if (prompt->type() == JavaScriptDialog::Type::BeforeUnload)
        prompt->accept();
    EXPECT(QTest::qWaitFor([&] { return !window || (replacement && replacement->type() == JavaScriptDialog::Type::BeforeUnload); }));
    EXPECT(!window);
}

TEST_CASE(a_background_tab_that_loads_does_not_cancel_a_window_close)
{
    QPointer window = &new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(*window);
    auto prompt = load_page_that_asks_to_stay(*window, 0);
    auto& tab = window->create_deferred_tab(URL::about_blank(), BrowserWindow::TabLocation::end());
    VERIFY(!tab.is_loaded());
    window->close();
    wait_for_close_prompt(prompt);
    tab.ensure_loaded();
    EXPECT(prompt->type() == JavaScriptDialog::Type::BeforeUnload);
    if (prompt->type() == JavaScriptDialog::Type::BeforeUnload)
        prompt->accept();
    EXPECT(QTest::qWaitFor([&] { return !window; }));
}

enum class CloseRequest {
    Window,
    Quit,
    RestartPrivateSession,
};

static void close_with_reloading_tab(CloseRequest request)
{
    Test::PageServer server { [](StringView path) {
        if (path != "/"sv)
            return Test::PageResponse { .status = "404 Not Found"sv };
        return Test::PageResponse { .body = R"~~~(
            <script>
                document.title = "Load " + (sessionStorage.count = Number(sessionStorage.count || 0) + 1);
                setTimeout(() => location.reload(), 50);
            </script>
        )~~~"sv };
    } };
    auto& application = Application::the();
    auto is_private = request == CloseRequest::RestartPrivateSession ? WebView::IsPrivate::Yes : WebView::IsPrivate::No;
    QPointer window = &application.new_window({ URL::about_blank(), URL::about_blank() }, {}, BrowserWindow::IsPopupWindow::No, is_private);
    auto cleanup = delete_after_test(*window);
    auto prompt = load_page_that_asks_to_stay(*window, 1);
    window->activate_tab(0);
    auto* first = window->current_tab();
    first->view().load(server.url("127.0.0.1"sv, "/"sv));
    VERIFY(QTest::qWaitFor([&] { return first->title().startsWith("Load "); }));

    switch (request) {
    case CloseRequest::Window:
        window->close();
        break;
    case CloseRequest::Quit:
        application.quit();
        break;
    case CloseRequest::RestartPrivateSession:
        application.restart_private_browsing_session();
        break;
    }
    wait_for_close_prompt(prompt);
    auto title = first->title();
    VERIFY(QTest::qWaitFor([&] { return first->title().startsWith("Load ") && first->title() != title; }));
    EXPECT(prompt->type() == JavaScriptDialog::Type::BeforeUnload);
    if (prompt->type() == JavaScriptDialog::Type::BeforeUnload)
        prompt->accept();
    EXPECT(QTest::qWaitFor([&] { return !window; }));
}

TEST_CASE(a_reloading_tab_does_not_cancel_a_window_close)
{
    close_with_reloading_tab(CloseRequest::Window);
}

TEST_CASE(a_reloading_tab_does_not_cancel_quit)
{
    // Quitting ends the whole application, which the other tests share.
    if (qEnvironmentVariableIsSet("LADYBIRD_TEST_QUIT")) {
        close_with_reloading_tab(CloseRequest::Quit);
        return;
    }
    QProcess process;
    auto environment = QProcessEnvironment::systemEnvironment();
    environment.insert("LADYBIRD_TEST_QUIT", "1");
    process.setProcessEnvironment(environment);
    process.setProcessChannelMode(QProcess::ForwardedChannels);
    process.start(QCoreApplication::applicationFilePath(), { "-j", "1", "a_reloading_tab_does_not_cancel_quit" });
    EXPECT(process.waitForFinished());
    EXPECT(process.exitStatus() == QProcess::NormalExit);
    EXPECT_EQ(process.exitCode(), 0);
}

TEST_CASE(a_reloading_tab_does_not_cancel_a_private_session_restart)
{
    close_with_reloading_tab(CloseRequest::RestartPrivateSession);
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (auto* window = as_if<BrowserWindow>(widget); window && window->is_private() == WebView::IsPrivate::Yes)
            window->deleteLater();
    }
}

static void close_page_during_quit(auto window)
{
    VERIFY(window);
    ScopeGuard cleanup = [&] { delete window.data(); };
    window->view().allow_scripts_to_close();
    load_html(window->view(), "<title>Ready</title>"sv);
    VERIFY(QTest::qWaitFor([&] { return window->windowTitle().startsWith("Ready"); }));
    DownloadInLastWindow download { *window };
    QPointer other = &new_window_with_blank_tabs(1);
    auto cleanup_other = delete_after_test(*other);
    Application::the().set_active_window(*other);
    download.on_question = [&](QMessageBox& question) {
        load_html(window->view(), "<script>window.close()</script>"sv);
        EXPECT(QTest::qWaitFor([&] { return !window; }));
        question.reject();
    };
    Application::the().quit();
    EXPECT(QTest::qWaitFor([&] { return !Application::the().is_quit_in_progress(); }));
    EXPECT_EQ(download.questions(), 1);
    EXPECT(!window);
    EXPECT(other && other->isVisible());
}

TEST_CASE(a_page_can_close_its_last_tab_during_the_quit_download_prompt)
{
    close_page_during_quit(QPointer { &new_window_with_blank_tabs(1) });
}

TEST_CASE(a_page_can_close_its_extension_window_during_the_quit_download_prompt)
{
    close_page_during_quit(open_extension_window());
}

static void close_page_while_an_extension_closes_its_window(Function<void()> before_page_closes = {})
{
    auto window = open_extension_window();
    VERIFY(window);
    ScopeGuard cleanup = [&] { delete window.data(); };
    window->view().allow_scripts_to_close();
    load_html(window->view(), "<title>Ready</title>"sv);
    VERIFY(QTest::qWaitFor([&] { return window->windowTitle().startsWith("Ready"); }));
    bool page_closed = false;
    window->view().on_close = [&, close = move(window->view().on_close)] {
        close();
        page_closed = true;
    };
    DownloadInLastWindow download { *window };
    download.on_question = [&](QMessageBox& question) {
        if (before_page_closes)
            before_page_closes();
        load_html(window->view(), "<script>window.close()</script>"sv);
        EXPECT(QTest::qWaitFor([&] { return page_closed; }));
        question.reject();
    };
    window->close_for_extension();
    EXPECT_EQ(download.questions(), 1);
    EXPECT(QTest::qWaitFor([&] { return !window; }));

    Vector<BrowserWindow*> other_windows;
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (auto* browser_window = as_if<BrowserWindow>(widget); browser_window && browser_window->isVisible())
            other_windows.append(browser_window);
    }
    VERIFY(other_windows.size() == 1);
    auto cleanup_other = delete_after_test(*other_windows.first());
}

TEST_CASE(keeping_downloads_replaces_an_extension_window_whose_page_closed_itself)
{
    close_page_while_an_extension_closes_its_window();
}

TEST_CASE(keeping_downloads_closes_an_extension_window_whose_page_closed_itself_beside_a_new_window)
{
    close_page_while_an_extension_closes_its_window([] { new_window_with_blank_tabs(1); });
}

TEST_CASE(canceling_quit_after_the_last_page_closed_leaves_a_live_tab)
{
    QPointer window = &new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(*window);
    window->view().allow_scripts_to_close();
    load_html(window->view(), "<title>Ready</title>"sv);
    VERIFY(QTest::qWaitFor([&] { return window->current_tab()->title() == "Ready"; }));
    QPointer tab = window->current_tab();
    bool closed = false;
    tab->view().on_close = [&, close = move(tab->view().on_close)] {
        close();
        closed = true;
    };
    DownloadInLastWindow download { *window };
    download.on_question = [&](QMessageBox& question) {
        load_html(tab->view(), "<script>window.close()</script>"sv);
        EXPECT(QTest::qWaitFor([&] { return closed; }));
        EXPECT(window && window->isVisible());
        question.reject();
    };
    Application::the().quit();
    EXPECT(QTest::qWaitFor([&] { return !Application::the().is_quit_in_progress(); }));
    EXPECT_EQ(download.questions(), 1);
    EXPECT(QTest::qWaitFor([&] { return !tab; }));
    VERIFY(window && window->tab_count() == 1);
    load_html(window->view(), "<title>Live</title>"sv);
    EXPECT(QTest::qWaitFor([&] { return window->current_tab()->title() == "Live"; }));
}

TEST_CASE(an_extension_can_remove_another_window_during_a_download_prompt)
{
    QPointer window = &new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(*window);
    DownloadInLastWindow download { *window };
    download.on_question = [&](QMessageBox& question) {
        QPointer other = &new_window_with_blank_tabs(1);
        auto cleanup_other = delete_after_test(*other);
        WebView::WindowRequest remove;
        remove.kind = WebView::WindowRequest::Kind::RemoveWindow;
        remove.window_key = other->hub_window_key();
        EXPECT(!do_window_request(remove).has_value());
        EXPECT(QTest::qWaitFor([&] { return !other; }));
        EXPECT(window && window->isVisible());
        question.reject();
    };
    window->close();
    EXPECT(QTest::qWaitFor([&] { return download.questions() == 1; }));
    EXPECT(window && window->isVisible());
}

TEST_CASE(an_extension_removing_a_window_during_the_quit_download_prompt_asks_a_page_that_never_agreed)
{
    QPointer window = &new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(*window);
    auto prompt = load_page_that_asks_to_stay(*window, 0);
    DownloadInLastWindow download { *window };
    QPointer other = &new_window_with_blank_tabs(1);
    auto cleanup_other = delete_after_test(*other);
    Application::the().set_active_window(*other);

    Application::the().quit();
    wait_for_close_prompt(prompt);
    VERIFY(other->is_window_close_approved());
    auto other_prompt = load_page_that_asks_to_stay(*other, 0);
    download.on_question = [&](QMessageBox& question) {
        WebView::WindowRequest remove;
        remove.kind = WebView::WindowRequest::Kind::RemoveWindow;
        remove.window_key = other->hub_window_key();
        Optional<Optional<String>> result;
        Application::the().do_window_request(remove, [&](Optional<String> error, Optional<u64>) { result = move(error); });
        EXPECT(QTest::qWaitFor([&] { return result.has_value() || (other_prompt && other_prompt->type() == JavaScriptDialog::Type::BeforeUnload); }));
        EXPECT(!result.has_value());
        if (!result.has_value()) {
            other_prompt->dismiss();
            EXPECT(QTest::qWaitFor([&] { return result.has_value(); }));
        }
        question.reject();
    };
    prompt->accept();
    EXPECT(QTest::qWaitFor([&] { return !Application::the().is_quit_in_progress(); }));
    EXPECT_EQ(download.questions(), 1);
    EXPECT(other && other->isVisible());
}

static void close_after_loading_page_during_download_prompt(int tab_index)
{
    QPointer window = &new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(*window);
    window->create_deferred_tab(URL::about_blank(), BrowserWindow::TabLocation::end());
    DownloadInLastWindow download { *window };
    QPointer<JavaScriptDialog> prompt;
    download.on_question = [&](QMessageBox& question) {
        prompt = load_page_that_asks_to_stay(*window, tab_index);
        for (auto* button : question.buttons()) {
            if (question.buttonRole(button) == QMessageBox::DestructiveRole) {
                button->click();
                return;
            }
        }
        VERIFY_NOT_REACHED();
    };
    window->close();
    EXPECT(QTest::qWaitFor([&] { return !window || (prompt && prompt->type() == JavaScriptDialog::Type::BeforeUnload); }));
    EXPECT(window && prompt);
    if (window && prompt)
        prompt->accept();
    EXPECT(QTest::qWaitFor([&] { return !window; }));
    EXPECT_EQ(download.questions(), 1);
}

TEST_CASE(a_page_loaded_during_the_download_prompt_gets_one_close_check)
{
    close_after_loading_page_during_download_prompt(0);
}

TEST_CASE(a_background_tab_that_loads_during_the_download_prompt_gets_a_close_check)
{
    close_after_loading_page_during_download_prompt(1);
}

#if defined(LADYBIRD_HAS_UPDATE_CHECK)
TEST_CASE(a_page_loaded_while_the_update_installer_starts_is_asked_before_the_window_closes)
{
    auto& application = Application::the();
    QPointer window = &new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(*window);
    static Atomic<bool> is_starting = false;
    static bool may_be_ready = false;
    static bool was_ready = false;
    auto run_update_installer = exchange(application.run_update_installer, [](ByteString const&, StringView) -> ErrorOr<RunningUpdateInstaller> {
        is_starting = true;
        return RunningUpdateInstaller {
            .waits_for_browser_to_end = [] { return was_ready = may_be_ready; },
            .has_ended = [] { return was_ready; },
        };
    });
    ScopeGuard restore = [&] { application.run_update_installer = run_update_installer; };

    HubClientStub& ui = HubConnection::the();
    auto click = [](QString const& label) {
        auto* popup = as_if<MessagePopover>(QApplication::activePopupWidget());
        VERIFY(popup);
        for (auto* button : popup->findChildren<QPushButton*>()) {
            if (button->text() == label) {
                button->click();
                popup->close_immediately();
                return;
            }
        }
        VERIFY_NOT_REACHED();
    };
    ui.app_display_update_check_result(WebView::UpdateCheckResult::Kind::UpdateAvailable, "1.2.3"_string, {}, WebView::InstallMethod::Installer, true, WebView::UpdateCheckTrigger::UserInitiated);
    click("Install update");
    ui.app_finish_update_download("1.2.3"_string, WebView::UpdateDownloadResult::Ready, "installer.exe"sv);
    ui.app_display_update_check_result(WebView::UpdateCheckResult::Kind::UpdateAvailable, "1.2.3"_string, {}, WebView::InstallMethod::Installer, true, WebView::UpdateCheckTrigger::UserInitiated);
    click("Restart");
    VERIFY(QTest::qWaitFor([&] { return is_starting.load(); }));

    auto prompt = load_page_that_asks_to_stay(*window, 0);
    may_be_ready = true;
    EXPECT(QTest::qWaitFor([&] { return !application.is_quit_in_progress() || prompt->type() == JavaScriptDialog::Type::BeforeUnload; }));
    EXPECT(application.is_quit_in_progress());
    if (application.is_quit_in_progress())
        prompt->dismiss();
    EXPECT(QTest::qWaitFor([&] { return !application.is_quit_in_progress(); }));
    EXPECT(window && window->isVisible());

    ui.app_display_update_check_result(WebView::UpdateCheckResult::Kind::UpToDate, {}, {}, WebView::InstallMethod::Installer, false, WebView::UpdateCheckTrigger::Automatic);
    if (auto* popup = as_if<MessagePopover>(QApplication::activePopupWidget()))
        popup->close_immediately();
}
#endif

TEST_CASE(close_other_tabs_prompts_one_at_a_time_and_keeps_the_tab_when_the_user_chooses_stay)
{
    auto& window = new_window_with_blank_tabs(3);
    auto cleanup = delete_after_test(window);
    auto second_prompt = load_page_that_asks_to_stay(window, 1);
    auto first_prompt = load_page_that_asks_to_stay(window, 2);
    QPointer first_prompting_tab = window.current_tab();
    auto& close_other_tabs = tab_menu_action(*window.tab_at(0), "Close Other Tabs");
    // The rightmost target should prompt first even when it is the active tab.
    close_other_tabs.trigger();

    wait_for_close_prompt(first_prompt);
    close_other_tabs.trigger();
    VERIFY(window.current_tab() == first_prompting_tab.data());
    EXPECT(!second_prompt->is_open());
    first_prompting_tab->request_close();
    VERIFY(first_prompt && first_prompt->type() == JavaScriptDialog::Type::BeforeUnload);
    first_prompt->dismiss();

    wait_for_close_prompt(second_prompt);
    EXPECT_EQ(window.current_tab(), window.tab_at(1));
    second_prompt->accept();
    VERIFY(QTest::qWaitFor([&] { return window.tab_count() == 2; }));
    EXPECT_EQ(window.tab_at(1), first_prompting_tab.data());

    close_other_tabs.trigger();
    wait_for_close_prompt(first_prompt);
    first_prompt->accept();
    EXPECT(QTest::qWaitFor([&] { return window.tab_count() == 1; }));
}

TEST_CASE(close_other_tabs_closes_a_tab_already_asking_to_navigate_away)
{
    auto& window = new_window_with_blank_tabs(2);
    auto cleanup = delete_after_test(window);
    auto dialog = load_page_that_asks_to_stay(window, 1);
    window.current_tab()->navigate(URL::about_blank());
    wait_for_close_prompt(dialog);

    tab_menu_action(*window.tab_at(0), "Close Other Tabs").trigger();
    wait_for_close_prompt(dialog);
    dialog->accept();
    EXPECT(QTest::qWaitFor([&] { return window.tab_count() == 1; }));
}

TEST_CASE(close_other_tabs_adds_tabs_to_a_pending_close_to_the_right)
{
    auto& window = new_window_with_blank_tabs(3);
    auto cleanup = delete_after_test(window);
    auto* kept = window.tab_at(1);
    auto prompt = load_page_that_asks_to_stay(window, 2);
    tab_menu_action(*kept, "Close Tabs to the Right").trigger();
    wait_for_close_prompt(prompt);

    tab_menu_action(*kept, "Close Other Tabs").trigger();
    prompt->dismiss();
    VERIFY(QTest::qWaitFor([&] { return window.tab_count() == 2; }));
    EXPECT_EQ(window.tab_at(0), kept);
}

TEST_CASE(close_other_tabs_closes_the_window_if_the_kept_tab_closes_during_a_prompt)
{
    QPointer window = &new_window_with_blank_tabs(2);
    auto cleanup = delete_after_test(*window);
    auto prompt = load_page_that_asks_to_stay(*window, 1);
    tab_menu_action(*window->tab_at(0), "Close Other Tabs").trigger();
    wait_for_close_prompt(prompt);

    window->request_to_close_tab(0);
    VERIFY(QTest::qWaitFor([&] { return window->tab_count() == 1; }));
    prompt->accept();
    EXPECT(QTest::qWaitFor([&] { return !window; }));
}

TEST_CASE(choosing_stay_when_closing_a_window_stops_the_tab_close_batch)
{
    auto& window = new_window_with_blank_tabs(3);
    auto cleanup = delete_after_test(window);
    auto prompt = load_page_that_asks_to_stay(window, 2);
    tab_menu_action(*window.tab_at(0), "Close Other Tabs").trigger();
    wait_for_close_prompt(prompt);

    Optional<bool> window_close_approved;
    window.request_close_preflight([&](bool approved) { window_close_approved = approved; });
    VERIFY(prompt && prompt->type() == JavaScriptDialog::Type::BeforeUnload);
    prompt->dismiss();
    VERIFY(QTest::qWaitFor([&] { return window_close_approved.has_value(); }));
    EXPECT_EQ(window_close_approved, false);
    EXPECT_EQ(window.tab_count(), 3);
}

TEST_CASE(closing_a_window_cancels_a_batch_waiting_on_another_tab)
{
    auto& window = new_window_with_blank_tabs(4);
    auto cleanup = delete_after_test(window);
    auto window_prompt = load_page_that_asks_to_stay(window, 1);
    auto batch_prompt = load_page_that_asks_to_stay(window, 3);
    tab_menu_action(*window.tab_at(0), "Close Other Tabs").trigger();
    wait_for_close_prompt(batch_prompt);

    window.activate_tab(1);
    Optional<bool> window_close_approved;
    window.request_close_preflight([&](bool approved) { window_close_approved = approved; });
    wait_for_close_prompt(window_prompt);

    window.activate_tab(3);
    VERIFY(batch_prompt && batch_prompt->type() == JavaScriptDialog::Type::BeforeUnload);
    batch_prompt->dismiss();
    VERIFY(window.tab_count() == 4);
    VERIFY(!window_close_approved.has_value());

    window.activate_tab(1);
    VERIFY(window_prompt && window_prompt->type() == JavaScriptDialog::Type::BeforeUnload);
    window_prompt->dismiss();
    VERIFY(QTest::qWaitFor([&] { return window_close_approved.has_value(); }));
    EXPECT_EQ(window_close_approved, false);
    EXPECT_EQ(window.tab_count(), 4);
}

TEST_CASE(close_tabs_to_the_right_returns_to_the_tab_selected_while_another_tab_was_closing)
{
    auto& window = new_window_with_blank_tabs(4);
    auto cleanup = delete_after_test(window);
    auto* selected_tab = window.tab_at(0);
    auto second_prompt = load_page_that_asks_to_stay(window, 2);
    auto first_prompt = load_page_that_asks_to_stay(window, 3);
    window.activate_tab(1);
    tab_menu_action(*window.current_tab(), "Close Tabs to the Right").trigger();

    wait_for_close_prompt(first_prompt);
    first_prompt->accept();
    // Switch tabs before the event loop delivers the first page's close notification.
    window.activate_tab(0);
    wait_for_close_prompt(second_prompt);
    second_prompt->accept();
    VERIFY(QTest::qWaitFor([&] { return window.tab_count() == 2; }));
    EXPECT_EQ(window.current_tab(), selected_tab);
}

TEST_CASE(a_page_that_opens_a_tab_after_switching_tabs_is_its_opener)
{
    auto& window = new_window_with_blank_tabs(3);
    auto cleanup = delete_after_test(window);
    window.activate_tab(2);
    auto* source = window.current_tab();
    load_html(source->view(), "<title>Source</title><script>onkeydown = () => window.open('about:blank')</script>"sv);
    VERIFY(QTest::qWaitFor([&] { return source->title() == "Source"; }));

    press_key_in_page(window);
    window.activate_tab(0);
    window.open_new_tab();
    auto* selected = window.current_tab();
    EXPECT_EQ(window.tab_count(), 4);
    VERIFY(QTest::qWaitFor([&] { return window.tab_count() == 5; }));

    auto* opened = window.current_tab();
    EXPECT_NE(opened, selected);
    EXPECT_EQ(window.tab_index(opened), window.tab_index(source) + 1);
    VERIFY(window.definitely_close_tab(window.tab_index(opened)));
    EXPECT_EQ(window.current_tab(), source);

    // The new tab was unrelated to the selected one, which therefore forgot its own opener.
    window.activate_tab(window.tab_index(selected));
    VERIFY(window.definitely_close_tab(window.tab_index(selected)));
    EXPECT_EQ(window.current_tab(), source);
}

TEST_CASE(closing_a_tab_returns_to_its_opener_after_closing_the_tabs_to_its_right)
{
    auto& window = new_window_with_blank_tabs(3);
    auto cleanup = delete_after_test(window);
    auto* opener = window.tab_at(0);
    auto prompt = load_page_that_asks_to_stay(window, 2);
    window.activate_tab(0);
    window.open_new_tab(BrowserWindow::TabLocation::at_index(2));
    auto* opened = window.current_tab();

    tab_menu_action(*opened, "Close Tabs to the Right").trigger();
    wait_for_close_prompt(prompt);
    prompt->accept();
    VERIFY(QTest::qWaitFor([&] { return window.tab_count() == 3; }));
    EXPECT_EQ(window.current_tab(), opened);
    VERIFY(window.definitely_close_tab(window.tab_index(opened)));
    EXPECT_EQ(window.current_tab(), opener);
}

TEST_CASE(a_canceled_window_close_keeps_the_opener_and_links_of_the_current_tab)
{
    for (bool approve_first : { false, true }) {
        auto& window = new_window_with_blank_tabs(2);
        auto cleanup = delete_after_test(window);
        auto* opener = window.tab_at(0);
        auto prompt = load_page_that_asks_to_stay(window, 1);
        window.activate_tab(0);
        window.open_new_tab();
        auto* opened = window.current_tab();
        auto location = BrowserWindow::TabLocation::after_current_tab();
        auto& first_link = window.create_deferred_tab(URL::about_blank(), location);

        Optional<bool> approved;
        window.request_close_preflight([&](bool answer) { approved = answer; });
        wait_for_close_prompt(prompt);
        if (approve_first)
            prompt->accept();
        else
            prompt->dismiss();
        VERIFY(QTest::qWaitFor([&] { return approved == approve_first; }));
        window.cancel_window_close_preflight();
        EXPECT_EQ(window.current_tab(), opened);

        auto& last_link = window.create_deferred_tab(URL::about_blank(), location);
        for (auto* next : { &first_link, &last_link, opener }) {
            VERIFY(window.definitely_close_tab(window.tab_widget().current_index()));
            EXPECT_EQ(window.current_tab(), next);
        }
    }
}

TEST_CASE(close_other_tabs_continues_when_a_view_disappears_during_the_close_check)
{
    auto& window = new_window_with_blank_tabs(3);
    auto cleanup = delete_after_test(window);
    load_page_that_asks_to_stay(window, 2);
    auto view_id = window.current_tab()->view().view_id();
    auto* kept = window.tab_at(0);
    tab_menu_action(*kept, "Close Other Tabs").trigger();

    HubConnection::the().async_destroy_view(view_id);
    VERIFY(QTest::qWaitFor([&] { return window.tab_count() == 1; }));
    EXPECT_EQ(window.current_tab(), kept);
}

TEST_CASE(retrying_a_close_before_the_page_answers_closes_only_that_tab)
{
    auto& window = new_window_with_blank_tabs(3);
    auto cleanup = delete_after_test(window);
    load_page_that_asks_to_stay(window, 2);
    QPointer closing_tab = window.current_tab();
    window.activate_tab(0);
    tab_menu_action(*window.current_tab(), "Close Other Tabs").trigger();

    // Retry before the event loop can deliver the page's reply.
    closing_tab->request_close();
    EXPECT_EQ(window.tab_index(closing_tab), -1);
    EXPECT_EQ(window.tab_count(), 2);
}

TEST_CASE(close_other_tabs_spares_a_tab_pinned_while_waiting_for_confirmation)
{
    auto& window = new_window_with_blank_tabs(3);
    auto cleanup = delete_after_test(window);
    auto dialog = load_page_that_asks_to_stay(window, 2);
    QPointer prompting_tab = window.current_tab();
    auto* pending = window.tab_at(1);
    window.activate_tab(0);
    tab_menu_action(*window.current_tab(), "Close Other Tabs").trigger();
    wait_for_close_prompt(dialog);
    window.pin_tab(*pending);
    dialog->accept();
    EXPECT(QTest::qWaitFor([&] { return !prompting_tab; }));
    EXPECT_EQ(window.tab_count(), 2);
    EXPECT_EQ(window.tab_at(0), pending);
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
    auto& window = new_window_with_blank_tabs(2);
    auto cleanup = delete_after_test(window);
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
    auto& window = new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(window);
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

    auto& window = new_window_with_blank_tabs(3);
    auto cleanup = delete_after_test(window);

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
    auto& window = new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(window);
    auto& view = window.view();
    HubClientStub& ui = HubConnection::the();
    EXPECT(!MUST(ui.handle(make<Messages::HubClient::ViewRequestFilePicker>(view.view_id(), Web::HTML::FileFilter {}, Web::HTML::AllowMultipleFiles::No))));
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

    auto& window = new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(window);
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
    HubClientStub& ui = HubConnection::the();
    EXPECT(!MUST(ui.handle(make<Messages::HubClient::ViewRequestPasteConfirmation>(window.view().view_id()))));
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

TEST_CASE(a_tab_cannot_be_pinned_until_it_refuses_to_close)
{
    auto& window = new_window_with_blank_tabs(2);
    auto cleanup = delete_after_test(window);
    auto dialog = load_page_that_asks_to_stay(window, 1);
    auto* tab = window.current_tab();
    tab_menu_action(*window.tab_at(0), "Close Other Tabs").trigger();
    EXPECT(!tab_menu_action(*tab, "Pin Tab").isEnabled());

    wait_for_close_prompt(dialog);
    WebView::WindowRequest pin;
    pin.kind = WebView::WindowRequest::Kind::SetTabPinned;
    pin.view_id = tab->view().view_id();
    pin.pinned = true;
    EXPECT(do_window_request(pin).has_value());
    VERIFY(!tab->is_pinned());

    dialog->dismiss();
    EXPECT(tab_menu_action(*tab, "Pin Tab").isEnabled());
    EXPECT(!do_window_request(pin).has_value());
    EXPECT(tab->is_pinned());
}

TEST_CASE(a_page_shows_one_color_picker_at_a_time)
{
    auto& window = new_window_with_blank_tabs(1);
    auto cleanup = delete_after_test(window);
    auto& view = window.current_tab()->view();

    view.on_request_color_picker(1, Color::Red);
    QPointer picker = view.findChild<QColorDialog*>();
    VERIFY(picker && QTest::qWaitForWindowExposed(picker));
    view.on_request_color_picker(2, Color::Blue);
    EXPECT_EQ(view.findChildren<QColorDialog*>().size(), 1);

    static_cast<QDialog&>(*picker).accept();
    EXPECT(QTest::qWaitFor([&] { return !picker; }));
    view.on_request_color_picker(3, Color::Blue);
    EXPECT_EQ(view.findChildren<QColorDialog*>().size(), 1);
}

TEST_CASE(a_picker_closes_when_the_frame_that_opened_it_is_removed)
{
    auto check_picker = [&](StringView type, StringView frame_host) {
        auto frames_to_keep = 2;
        auto frame = MUST(String::formatted(R"(
            <!doctype html>
            <input type="{}">
            <script>
                onclick = () => document.querySelector("input").showPicker();
                requestAnimationFrame(() => requestAnimationFrame(() => parent.postMessage("Ready", "*")));
            </script>
        )"sv,
            type));
        auto top = MUST(String::formatted(R"(
            <!doctype html>
            <style>
                body {{ margin: 0 }}
                iframe {{ border: 0; width: 100vw; height: 100vh }}
            </style>
            <iframe></iframe><iframe></iframe>
            <script>
                let ready = 0;
                onmessage = () => {{
                    if (++ready === 2)
                        document.title = "2 frames";
                }};
                for (const frame of document.querySelectorAll("iframe"))
                    frame.src = "http://{}:" + location.port + "/frame";
                setInterval(async () => {{
                    const response = await fetch("/frames-to-keep");
                    const count = Number(await response.text());
                    if (count >= frames.length)
                        return;
                    document.querySelector("iframe:last-of-type").remove();
                    document.title = `${{count}} frames`;
                }}, 50);
            </script>
        )"sv,
            frame_host));
        Test::PageServer server([&](StringView path) {
            if (path == "/frames-to-keep"sv)
                return Test::PageResponse { .body = frames_to_keep == 2 ? "2"sv : (frames_to_keep == 1 ? "1"sv : "0"sv) };
            return Test::PageResponse { .body = path == "/frame"sv ? frame : top };
        });
        QPointer window = &Application::the().new_window({ server.url("localhost"sv, "/"sv) });
        auto& view = window->current_tab()->view();
        VERIFY(QTest::qWaitFor([&] { return view.title() == "2 frames"_utf16; }));
        send_mouse_event(view, QEvent::MouseButtonPress, Qt::LeftButton);
        send_mouse_event(view, QEvent::MouseButtonRelease, Qt::NoButton);

        QPointer<QDialog> picker;
        VERIFY(QTest::qWaitFor([&] {
            picker = view.findChild<QDialog*>();
            return picker && picker->isVisible();
        }));
        frames_to_keep = 1;
        VERIFY(QTest::qWaitFor([&] { return view.title() == "1 frames"_utf16; }));
        EXPECT(picker && picker->isVisible());
        frames_to_keep = 0;
        EXPECT(QTest::qWaitFor([&] { return !picker || !picker->isVisible(); }));
        window->close();
        VERIFY(QTest::qWaitFor([&] { return !window; }));
    };
    for (auto type : { "color"sv, "date"sv, "file"sv })
        check_picker(type, "localhost"sv);
    // showPicker() throws for a date input in a frame of another origin.
    for (auto type : { "color"sv, "file"sv })
        check_picker(type, "127.0.0.1"sv);
}

TEST_CASE(a_hidden_tab_awaiting_a_close_decision_cannot_be_unloaded)
{
    auto& window = new_window_with_blank_tabs(3);
    auto cleanup = delete_after_test(window);
    auto dialog = load_page_that_asks_to_stay(window, 2);
    auto* tab = window.current_tab();
    window.activate_tab(0);
    VERIFY(window.other_tabs_to_unload_with(*tab).has_value());
    tab_menu_action(*window.current_tab(), "Close Other Tabs").trigger();
    wait_for_close_prompt(dialog);

    window.activate_tab(0);
    EXPECT(!window.other_tabs_to_unload_with(*tab).has_value());
    dialog->dismiss();
    EXPECT(window.other_tabs_to_unload_with(*tab).has_value());
    VERIFY(QTest::qWaitFor([&] { return window.tab_count() == 2; }));

    // Unloading the tab should drop the process ID from its label without losing the page title.
    VERIFY(window.tab_at(1) == tab);
    auto& settings = Application::settings();
    auto option = WebView::ConfigVariableID::ShowWebContentProcessIDInTabTitle;
    auto previous = settings.config_variable_as_bool(option);
    ScopeGuard restore_setting = [&] { settings.set_config_variable(option, previous); };
    settings.set_config_variable(option, true);
    EXPECT(tab->title().startsWith("Drafta ["));
    window.unload_tab(*tab);
    VERIFY(QTest::qWaitFor([&] { return !window.tab_at(1)->is_loaded(); }));
    EXPECT_EQ(window.tab_at(1)->title(), QStringLiteral("Drafta"));
}

TEST_CASE(close_other_tabs_continues_after_a_crash_and_the_tab_can_prompt_again)
{
    auto& window = new_window_with_blank_tabs(3);
    auto cleanup = delete_after_test(window);
    auto dialog = load_page_that_asks_to_stay(window, 2);
    QPointer tab = window.current_tab();
    tab_menu_action(*window.tab_at(0), "Close Other Tabs").trigger();
    wait_for_close_prompt(dialog);

    auto pid = tab->view().web_content_pid();
    VERIFY(pid > 0);
    TRY_OR_FAIL(Core::Process::terminate_process(pid, Core::Process::TerminationMode::Forceful));
    VERIFY(QTest::qWaitFor([&] { return tab && tab->view().crash_overlay_active(); }));
    VERIFY(QTest::qWaitFor([&] { return window.tab_count() == 2; }));
    VERIFY(tab && window.tab_at(1) == tab.data());

    dialog = load_page_that_asks_to_stay(window, 1);
    tab->request_close();
    VERIFY(window.tab_count() == 2);
    wait_for_close_prompt(dialog);
    dialog->dismiss();
}

TEST_CASE(close_other_tabs_continues_in_the_original_window_when_the_prompting_tab_moves)
{
    auto& destination = new_window_with_blank_tabs(1);
    auto cleanup_destination = delete_after_test(destination);
    auto& source = new_window_with_blank_tabs(4);
    auto cleanup_source = delete_after_test(source);
    auto dialog = load_page_that_asks_to_stay(source, 3);
    auto* kept = source.tab_at(0);
    auto* moved = source.tab_at(2);
    tab_menu_action(*kept, "Close Other Tabs").trigger();
    wait_for_close_prompt(dialog);

    source.move_tab_to_window(3, destination, 1);
    source.move_tab_to_window(2, destination, 2, Web::HTML::ActivateTab::No);
    EXPECT(QTest::qWaitFor([&] { return source.tab_count() == 1; }));
    EXPECT_EQ(source.tab_at(0), kept);
    VERIFY(dialog && dialog->is_open());
    dialog->accept();
    VERIFY(QTest::qWaitFor([&] { return destination.tab_count() == 2; }));
    EXPECT_EQ(destination.tab_at(1), moved);
}

TEST_CASE(bookmarks_menu_only_tracks_the_window_that_opened_it)
{
    auto& first_window = new_window_with_blank_tabs(2);
    auto cleanup_first_window = delete_after_test(first_window);
    auto* menu = Application::the().bookmarks_menu();
    // Simulate a global menu requesting the contents without opening the menu.
    menu->aboutToShow();

    auto& second_window = new_window_with_blank_tabs(2);
    auto cleanup_second_window = delete_after_test(second_window);
    menu->popup({});

    first_window.activate_tab(1);
    EXPECT(menu->isVisible());
    second_window.activate_tab(1);
    EXPECT(!menu->isVisible());
}

TEST_CASE(changing_the_active_tab_dismisses_the_file_and_bookmarks_menus)
{
    auto& window = new_window_with_blank_tabs(4);
    auto cleanup = delete_after_test(window);
    auto* last_tab = window.tab_at(3);
    auto* file_menu = window.menuBar()->actions().first()->menu();
    auto* bookmarks_menu = Application::the().bookmarks_menu();

    for (auto* menu : { file_menu, bookmarks_menu }) {
        window.activate_tab(window.tab_index(last_tab));
        menu->popup({});

        VERIFY(window.definitely_close_tab(0));
        EXPECT_EQ(window.current_tab(), last_tab);
        EXPECT(menu->isVisible());

        window.activate_tab(0);
        EXPECT(!menu->isVisible());
        menu->close();
    }
}

TEST_CASE(moving_a_background_tab_to_another_window_dismisses_its_menu)
{
    auto& destination = new_window_with_blank_tabs(1);
    auto cleanup_destination = delete_after_test(destination);
    auto& source = new_window_with_blank_tabs(2);
    auto cleanup_source = delete_after_test(source);
    auto* menu = source.tab_at(1)->context_menu();
    menu->popup({});
    VERIFY(menu->isVisible());

    source.move_tab_to_window(1, destination, 1, Web::HTML::ActivateTab::No);
    EXPECT(!menu->isVisible());
}

TEST_CASE(changing_the_active_tab_during_a_strip_drag_cancels_the_move)
{
    auto& window = new_window_with_blank_tabs(2);
    auto cleanup = delete_after_test(window);
    auto* first_tab = window.tab_at(0);
    drag_tab(window, 1, 0, [&] { window.activate_tab(0); });
    EXPECT_EQ(window.tab_at(0), first_tab);
    EXPECT_EQ(window.current_tab(), first_tab);
}

#ifndef AK_OS_MACOS
static QWidget* swipe_indicator(WebContentView& view)
{
    return view.findChild<QWidget*>("LadybirdSwipeIndicator");
}

static void send_touchpad_scroll(WebContentView& view, Qt::ScrollPhase phase, QPoint pixel_delta)
{
    auto position = view.rect().center();
    QWheelEvent event { position, view.mapToGlobal(position), pixel_delta, {}, Qt::NoButton, Qt::NoModifier, phase, false };
    QCoreApplication::sendEvent(&view, &event);
}

static void load_page_with_history_to_go_back_in(WebContentView& view, StringView html)
{
    load_html(view, MUST(String::formatted("{}<script>onpopstate = () => document.title = 'Went back'; onload = () => {{ history.pushState(null, '', ''); document.title = 'Ready'; }}</script>", html)));
    VERIFY(QTest::qWaitFor([&] { return view.title() == "Ready"_utf16 && view.can_navigate_back() && view.has_frame_at_viewport_size(); }));
}

TEST_CASE(a_touchpad_swipe_goes_back_once_the_indicator_is_all_the_way_in)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto cleanup = delete_after_test(window);
    auto& view = window.view();
    load_page_with_history_to_go_back_in(view, "<body style='height: 5000px'>"sv);

    // A swipe that turns around before the fingers lift navigates nowhere.
    send_touchpad_scroll(view, Qt::ScrollBegin, { 40, 0 });
    EXPECT(QTest::qWaitFor([&] { return swipe_indicator(view) != nullptr; }));
    send_touchpad_scroll(view, Qt::ScrollUpdate, { 400, 0 });
    send_touchpad_scroll(view, Qt::ScrollUpdate, { -40, 0 });
    send_touchpad_scroll(view, Qt::ScrollEnd, {});
    EXPECT(QTest::qWaitFor([&] { return swipe_indicator(view) == nullptr; }));
    EXPECT(view.title() == "Ready"_utf16);

    send_touchpad_scroll(view, Qt::ScrollBegin, { 40, 0 });
    EXPECT(QTest::qWaitFor([&] { return swipe_indicator(view) != nullptr; }));
    send_touchpad_scroll(view, Qt::ScrollUpdate, { 400, 0 });
    send_touchpad_scroll(view, Qt::ScrollEnd, {});
    EXPECT(QTest::qWaitFor([&] { return view.title() == "Went back"_utf16; }));
}

TEST_CASE(a_touchpad_swipe_does_not_fling_the_page)
{
    auto& window = Application::the().new_window({ URL::about_blank() });
    auto cleanup = delete_after_test(window);
    auto& view = window.view();
    // The page is slow to let go of the gesture, so that the fingers go on for a while before the swipe starts.
    load_page_with_history_to_go_back_in(view, R"(<body style='height: 50000px'><script>
        addEventListener('wheel', () => { const start = performance.now(); while (performance.now() - start < 50); }, { once: true, passive: false });
        onscroll = () => document.title = scrollY;
    </script>)"sv);

    int distance_sent = 20;
    send_touchpad_scroll(view, Qt::ScrollBegin, { 30, -20 });
    EXPECT(QTest::qWaitFor([&] {
        if (swipe_indicator(view))
            return true;
        distance_sent += 20;
        send_touchpad_scroll(view, Qt::ScrollUpdate, { 30, -20 });
        return false;
    }));

    // The page may take a while to catch up with the steps from before the swipe, but only a fling goes farther.
    auto scrolled_farther_than_the_fingers = [&] { return view.title().to_utf8().to_number<double>().value_or(0) > distance_sent; };
    EXPECT(!QTest::qWaitFor(scrolled_farther_than_the_fingers, 200));
    send_touchpad_scroll(view, Qt::ScrollEnd, {});
}
#endif
