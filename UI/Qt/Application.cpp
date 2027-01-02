/*
 * Copyright (c) 2024, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
#include <AK/Hex.h>
#include <AK/TemporaryChange.h>
#include <AK/Utf8View.h>
#include <Hub/LaunchArguments.h>
#include <LibCore/ArgsParser.h>
#include <LibCore/BrowserVersion.h>
#include <LibCore/Environment.h>
#include <LibCore/EventLoop.h>
#include <LibCore/FileWatcher.h>
#include <LibCore/GeolocationProvider.h>
#include <LibCore/Platform/ProcessResourceUsage.h>
#include <LibCore/Process.h>
#include <LibCore/Socket.h>
#include <LibCore/System.h>
#include <LibDatabase/Database.h>
#include <LibHTTP/HeaderList.h>
#include <LibIPC/EncodedBytes.h>
#include <LibIPC/Transport.h>
#include <LibThreading/Thread.h>
#include <LibThreading/ThreadPool.h>
#include <LibURL/ExtensionScheme.h>
#include <LibURL/InternalURLs.h>
#include <LibURL/Parser.h>
#include <LibURL/URL.h>
#include <LibWebCommon/MimeSniff/MimeType.h>
#include <LibWebCommon/WebView/Utilities.h>
#include <LibWebView/AutocompleteService.h>
#include <LibWebView/BrowserProcess.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CrashReport.h>
#include <LibWebView/CrashReportOutbox.h>
#include <LibWebView/CrashReportStore.h>
#include <LibWebView/ExtensionPlaces.h>
#include <LibWebView/FaviconStore.h>
#include <LibWebView/HistoryStore.h>
#include <LibWebView/NotificationBackend.h>
#include <LibWebView/PageTranslation.h>
#include <LibWebView/PictureInPictureManager.h>
#include <LibWebView/ReportSubmission.h>
#include <UI/Qt/BackgroundTabLoader.h>
#include <UI/Qt/BookmarksPage.h>
#include <UI/Qt/HubConnection.h>
#include <UI/Qt/SystemAppearance.h>
#if defined(AK_OS_MACOS)
#    include <AK/AtomicRefCounted.h>
#    include <LibCore/MachPort.h>
#    include <LibIPC/MachBootstrapListener.h>
#    include <LibIPC/Transport.h>
#    include <LibIPC/TransportBootstrapMach.h>
#    include <LibWebView/MediaSessionPlatformBackendMacOS.h>
#    include <LibWebView/NotificationBackendMacOS.h>
#    include <mach/mach.h>
#elif defined(AK_OS_LINUX) || defined(AK_OS_FREEBSD)
#    include <LibWebView/NotificationBackendFreedesktop.h>
#endif
#include <LibWebView/NoOpNotificationBackend.h>
#include <LibWebView/SystemDescription.h>
#include <LibWebView/Translator.h>
#include <LibWebView/URL.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebCompatReport.h>
#include <LibWebView/WebContentPage.h>
#include <UI/Qt/Application.h>
#include <UI/Qt/BookmarkDialog.h>
#include <UI/Qt/Bookmarks.h>
#include <UI/Qt/ChromeLayout.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/CompositorLayersWindow.h>
#include <UI/Qt/DevToolsPane.h>
#include <UI/Qt/DialogLifetime.h>
#include <UI/Qt/DownloadsPage.h>
#include <UI/Qt/EventLoopImplementationQt.h>
#include <UI/Qt/ExtensionWindow.h>
#include <UI/Qt/ExternalURLHandler.h>
#include <UI/Qt/HistoryPage.h>
#include <UI/Qt/Menu.h>
#include <UI/Qt/PageCard.h>
#include <UI/Qt/PictureInPictureWindow.h>
#include <UI/Qt/PlainText.h>
#include <UI/Qt/Popover.h>
#include <UI/Qt/ProcessManagerWindow.h>
#include <UI/Qt/RemoteDownloads.h>
#include <UI/Qt/SessionStore.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/Tab.h>
#include <UI/Qt/Theme.h>
#include <UI/Qt/VersionPage.h>
#include <UI/Qt/WebContentView.h>
#include <UI/Qt/WebUIPage.h>

#if defined(AK_OS_MACOS)
#    include <UI/Qt/ApplicationIcon.h>
#    include <UI/Qt/CaptureAuthorizerMacOS.h>
#    include <UI/Qt/DefaultBrowserMacOS.h>
#    include <UI/Qt/LaunchURLsMacOS.h>
#    include <UI/Qt/MacWindow.h>
#    include <UI/Qt/ScrollbarPreferencesMac.h>
#    include <UI/Qt/SpellCheckerMac.h>
#endif

#if defined(LADYBIRD_HAS_SPARKLE)
#    include <UI/Qt/SoftwareUpdaterMac.h>
#endif

#if defined(LADYBIRD_HAS_TRANSLATOR)
#    include <UI/Qt/TranslatorMac.h>
#endif

#if defined(AK_OS_LINUX)
#    include <UI/Qt/DefaultBrowserLinux.h>
#    include <UI/Qt/X11Window.h>
#endif

#if defined(AK_OS_WINDOWS)
#    include <LibFileSystem/FileSystem.h>
#    include <LibIPC/HandleBroker.h>
#    include <LibWebView/MediaSessionPlatformBackendWindows.h>
#    include <UI/Qt/CaptureAuthorizerWindows.h>
#    include <UI/Qt/DefaultBrowserWindows.h>
#    include <UI/Qt/SpellCheckerWindows.h>
#endif

#if !defined(AK_OS_WINDOWS)
#    include <sys/wait.h>
#    include <unistd.h>
#endif

#include <QAction>
#include <QActionGroup>
#include <QClipboard>
#include <QDesktopServices>
#include <QDir>
#include <QFile>
#include <QFileDialog>
#include <QFileInfo>
#include <QFileOpenEvent>
#include <QFont>
#include <QFontDatabase>
#include <QKeyEvent>
#include <QKeySequence>
#include <QLocale>
#include <QLoggingCategory>
#include <QMenu>
#include <QMenuBar>
#include <QMessageBox>
#include <QMimeData>
#include <QMimeDatabase>
#include <QPointer>
#include <QSaveFile>
#include <QScreen>
#include <QShortcut>
#include <QStandardPaths>
#include <QStringDecoder>
#include <QTimer>

#if defined(AK_OS_MACOS)
#    include <QUtiMimeConverter>
#endif

#if defined(AK_OS_MACOS)
#    include <LibCore/TimeZoneWatcher.h>
#endif

#if defined(AK_OS_WINDOWS)
#    include <AK/Windows.h>
#    include <QAbstractNativeEventFilter>
#    include <QAccessible>
#    include <objbase.h>
#    include <uiautomation.h>
#endif

template<>
constexpr bool AllocatedWithSystemAllocator<QWidget> = true;

namespace Ladybird {

#if !defined(Q_OS_MACOS) && !defined(Q_OS_WIN)
// Orca 49.7 removed support for the ~/.local/share/orca/orca-scripts/ directory as a means to directly load custom
// user/app-supplied scripts. We still deliver our custom script there — but to make it work, we plumb into the means
// Orca now uses for loading customer user-supplied scripts: Orca's orca-customizations.py file. So, in that file, we
// mark/delimit the block we own — to ensure we don't change any content outside that (the user's own manual additions).
static constexpr QByteArrayView ORCA_CUSTOMIZATIONS_BEGIN_MARKER = "# --- Ladybird-bootstrap-begin ---";
static constexpr QByteArrayView ORCA_CUSTOMIZATIONS_END_MARKER = "# --- Ladybird-bootstrap-end ---";

static void install_orca_customizations_bootstrap(QString const& orca_dir)
{
    QFile bootstrap_resource(QStringLiteral(":/OrcaScripts/orca_customizations_bootstrap.py"));
    if (!bootstrap_resource.open(QIODevice::ReadOnly))
        return;

    QByteArray managed_region;
    managed_region.append(ORCA_CUSTOMIZATIONS_BEGIN_MARKER);
    managed_region.append('\n');
    managed_region.append(bootstrap_resource.readAll());
    if (!managed_region.endsWith('\n'))
        managed_region.append('\n');
    managed_region.append(ORCA_CUSTOMIZATIONS_END_MARKER);
    managed_region.append('\n');

    auto customizations_path = orca_dir + QStringLiteral("/orca-customizations.py");

    QByteArray existing_content;
    if (QFile::exists(customizations_path)) {
        QFile existing(customizations_path);
        if (existing.open(QIODevice::ReadOnly))
            existing_content = existing.readAll();
    }

    auto begin_idx = existing_content.indexOf(ORCA_CUSTOMIZATIONS_BEGIN_MARKER);
    auto end_idx = existing_content.indexOf(ORCA_CUSTOMIZATIONS_END_MARKER);

    QByteArray new_content;
    if (begin_idx < 0 || end_idx < 0 || end_idx < begin_idx) {
        new_content = existing_content;
        if (!new_content.isEmpty() && !new_content.endsWith('\n'))
            new_content.append('\n');
        new_content.append(managed_region);
    } else {
        auto end_of_end_line = existing_content.indexOf('\n', end_idx);
        if (end_of_end_line < 0)
            end_of_end_line = existing_content.size();
        else
            ++end_of_end_line;
        new_content = existing_content.left(begin_idx)
            + managed_region
            + existing_content.mid(end_of_end_line);
    }

    if (new_content == existing_content)
        return;

    // Write atomically: the file holds the user's own customizations outside the managed region (preserved in
    // new_content), and QFile::open(WriteOnly) truncates it at open() — so a crash or short write before write()
    // completes would destroy them. QSaveFile writes to a temporary and renames only on commit().
    QSaveFile out(customizations_path);
    if (out.open(QIODevice::WriteOnly)) {
        out.write(new_content);
        out.commit();
    }
}

static void install_orca_scripts()
{
    static constexpr auto scripts = Array {
        "__init__.py"sv,
        "script.py"sv,
        "script_utilities.py"sv,
    };

    auto orca_dir = QStandardPaths::writableLocation(QStandardPaths::GenericDataLocation)
        + QStringLiteral("/orca");
    auto dest_dir = QDir(orca_dir + QStringLiteral("/orca-scripts/Ladybird"));

    if (!dest_dir.exists())
        dest_dir.mkpath(QStringLiteral("."));

    for (auto script_name : scripts) {
        auto resource_path = QStringLiteral(":/OrcaScripts/Ladybird/%1")
                                 .arg(QString::fromUtf8(script_name.characters_without_null_termination(), script_name.length()));
        auto dest_path = dest_dir.filePath(
            QString::fromUtf8(script_name.characters_without_null_termination(), script_name.length()));

        QFile resource(resource_path);
        if (!resource.open(QIODevice::ReadOnly))
            continue;

        auto resource_data = resource.readAll();

        QFile existing(dest_path);
        if (existing.exists() && existing.open(QIODevice::ReadOnly)) {
            if (existing.readAll() == resource_data)
                continue;
            existing.close();
        }

        QFile out(dest_path);
        if (out.open(QIODevice::WriteOnly))
            out.write(resource_data);
    }

    install_orca_customizations_bootstrap(orca_dir);
}
#endif

#if defined(AK_OS_WINDOWS)
class NativeWindowsTimeChangeEventFilter : public QAbstractNativeEventFilter {
public:
    bool nativeEventFilter(QByteArray const& event_type, void* message, qintptr*) override
    {
        if (event_type != QByteArrayLiteral("windows_generic_MSG"))
            return false;
        if (static_cast<MSG const*>(message)->message != WM_TIMECHANGE)
            return false;
        if (auto* hub = HubConnection::the_if_connected())
            hub->async_system_time_zone_changed();
        return false;
    }
};

// While a window is resized or moved, or a menu or a native dialog is open, Windows runs a message loop of its own. Qt's
// internal window then hears that there are posted events, but delivers them only once the message queue is empty,
// which it never is while the pointer keeps moving. Our deferred work, such as pushing the page's new viewport size,
// and the reads of IPC pipes are all posted, so they would wait until the pointer stops. So they are delivered as soon
// as the internal window hears of them: within Qt's own loop, it hears of them only after Qt has delivered them.
class NativeWindowsDispatcherEventFilter : public QAbstractNativeEventFilter {
public:
    bool nativeEventFilter(QByteArray const& event_type, void*, qintptr*) override
    {
        if (event_type != QByteArrayLiteral("windows_dispatcher_MSG") || m_is_delivering)
            return false;
        TemporaryChange delivering { m_is_delivering, true };
        QCoreApplication::sendPostedEvents();
        return false;
    }

private:
    bool m_is_delivering { false };
};

class NativeWindowsAccessibilityRequestEventFilter : public QAbstractNativeEventFilter {
public:
    bool nativeEventFilter(QByteArray const& event_type, void* message, qintptr* result) override
    {
        if (event_type != QByteArrayLiteral("windows_generic_MSG") || QAccessible::isActive())
            return false;
        auto const* msg = static_cast<MSG const*>(message);
        if (msg->message != WM_GETOBJECT || static_cast<LONG>(msg->lParam) == UiaRootObjectId)
            return false;
        if (result)
            *result = 0;
        return true;
    }
};

#endif

static constexpr int new_window_cascade_offset = 32;

static Vector<BrowserWindow*> visible_browser_windows_active_first(BrowserWindow* active_window)
{
    Vector<BrowserWindow*> windows;
    if (active_window && active_window->isVisible())
        windows.append(active_window);
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (auto* window = as_if<BrowserWindow>(widget); window && window != active_window && window->isVisible())
            windows.append(window);
    }
    return windows;
}

// Whether this process is a browser by now, rather than a launch that may still hand over to another browser and end.
static bool s_browser_has_started = false;
static Vector<ByteString> s_urls_opened_before_browser_started;

class LadybirdQApplication : public QApplication {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit LadybirdQApplication(Main::Arguments& arguments)
        : QApplication(arguments.argc, arguments.argv)
    {
#if defined(AK_OS_MACOS)
        setQuitOnLastWindowClosed(false);
        install_appkit_event_capture();
        install_appkit_popup_attachment();
        install_appkit_first_responder_repair();
#endif
        installEventFilter(&m_plain_text_event_filter);
#if defined(AK_OS_WINDOWS)
        installNativeEventFilter(&m_dispatcher_event_filter);
        installNativeEventFilter(&m_accessibility_request_event_filter);
        if (!Core::Environment::has("TZ"sv))
            installNativeEventFilter(&m_time_change_event_filter);
#endif

        // Suppress some warnings that end up flooding the console when Orca is in use. QSpiAccessibleBridge logs both
        // (1) one-time at startup, a couple warnings for some AT-SPI2 methods it doesn't implement, and (2) for *every*
        // single Orca navigation action a user makes *every* time, warns about upstream Qt gaps in scroll-related stuff
        // we can't fix from here. So, this silences all those warnings. But if/when you *do* actually want to see the
        // messages — to debug Qt's bridge behavior, or whatever — you can override this with QT_LOGGING_RULES.
        QLoggingCategory::setFilterRules(QStringLiteral("qt.accessibility.atspi=false"));
    }

    virtual bool notify(QObject* receiver, QEvent* event) override
    {
        // The browser passes some keys on again later, such as one that the page did not handle. Only those from the
        // system are new.
        if (!event->spontaneous() || !receiver->isWidgetType() || !first_is_one_of(event->type(), QEvent::KeyPress, QEvent::KeyRelease))
            return QApplication::notify(receiver, event);

        auto const& key_event = static_cast<QKeyEvent const&>(*event);
        if (event->type() == QEvent::KeyPress && !key_event.isAutoRepeat())
            WebContentView::did_press_key(key_event, static_cast<QWidget&>(*receiver));

        // The receiver can be gone after this, as a dialog is that a key closed.
        auto handled = QApplication::notify(receiver, event);
        if (event->type() == QEvent::KeyRelease && !key_event.isAutoRepeat())
            WebContentView::did_release_key(key_event);
        return handled;
    }

    virtual bool event(QEvent* event) override
    {
        // NB: Events also arrive while the launch asks the user what to do about a browser that is already running.
        //     There is no browser to handle them then, so what the user opens meanwhile waits for the browser.
        if (!s_browser_has_started) {
            if (event->type() == QEvent::FileOpen) {
                auto const& open_event = *static_cast<QFileOpenEvent const*>(event);
                auto const qurl = open_event.url();
                s_urls_opened_before_browser_started.append(qurl.isEmpty() ? ak_byte_string_from_qstring(open_event.file()) : ByteString { qurl.toEncoded().constData() });
                return true;
            }
            return QApplication::event(event);
        }

        auto& application = Application::the();
        auto const event_type = event->type();

        switch (event_type) {
        case QEvent::ApplicationPaletteChange:
            // Qt can change the palette without reporting a new color scheme. Recompute the
            // colors a theme left to us before the widgets pick them up.
            Theme::refresh_extension_colors();
            break;
        case QEvent::FileOpen: {
            if (!application.on_open_file)
                break;

            auto const& open_event = *static_cast<QFileOpenEvent const*>(event);
            auto const qurl = open_event.url();
            if (!qurl.isEmpty()) {
                if (auto url = ak_url_from_qurl(qurl); url.has_value())
                    application.on_open_file(url.release_value());
                break;
            }

            auto file = ak_string_from_qstring(open_event.file());

            if (auto file_url = WebView::sanitize_url(file); file_url.has_value())
                application.on_open_file(file_url.release_value());
            break;
        }

#if defined(AK_OS_MACOS)
        case QEvent::Quit:
            // The system asks the application to quit (from the Dock, or at logout) with a spontaneous Quit event, and
            // so does QApplication::quit(), which on macOS terminates through the system. So until every window's pages
            // have agreed, the termination is canceled and quit() asks the pages instead — and then finishes by itself.
            if (event->spontaneous() && !application.is_finishing_quit()) {
                application.quit();
                event->ignore();
                return true;
            }
            break;
#endif

        default:
            break;
        }

        auto handled = QApplication::event(event);

#if defined(AK_OS_MACOS)
        if (event_type == QEvent::ApplicationActivate) {
            auto windows = visible_browser_windows_active_first(application.active_window_if_any());
            if (windows.is_empty())
                application.open_new_window(WebView::IsPrivate::No);
            else if (all_of(windows, [](auto* window) { return window->isMinimized(); }))
                windows.first()->bring_to_front();
        }
#endif

        return handled;
    }

#if defined(AK_OS_MACOS)
    void create_application_menu_bar()
    {
        m_menu_bar = Application::the().create_application_menu_bar(Application::ForBrowserWindow::No);
    }

    void create_dock_menu()
    {
        if (m_dock_menu)
            return;

        // NB: AppKit lists the application's windows in the dock menu by itself.
        m_dock_menu = new QMenu(m_menu_bar);

        auto* new_window_action = m_dock_menu->addAction("New Window");
        QObject::connect(new_window_action, &QAction::triggered, m_dock_menu, [] {
            Application::the().open_new_window(WebView::IsPrivate::No);
        });

        auto* new_private_window_action = m_dock_menu->addAction("New Private Window");
        QObject::connect(new_private_window_action, &QAction::triggered, m_dock_menu, [] {
            Application::the().open_new_window(WebView::IsPrivate::Yes);
        });

        m_dock_menu->setAsDockMenu();
    }
#endif

    PlainTextEventFilter m_plain_text_event_filter;
#if defined(AK_OS_WINDOWS)
    NativeWindowsDispatcherEventFilter m_dispatcher_event_filter;
    NativeWindowsAccessibilityRequestEventFilter m_accessibility_request_event_filter;
    NativeWindowsTimeChangeEventFilter m_time_change_event_filter;
#endif

#if defined(AK_OS_MACOS)
    QMenuBar* m_menu_bar { nullptr };
    QMenu* m_dock_menu { nullptr };
#endif
};

#if defined(AK_OS_MACOS)
// Qt stores a MIME type it has no converter for under a private type that only Qt applications can read. This puts PNG
// data on the pasteboard as public.png, for other applications to paste. The bytes pass through undecoded, as they may
// come from a page.
class PNGMimeConverter final : public QUtiMimeConverter {
public:
    AK_ALLOC_WITH_KMALLOC;

    virtual QString utiForMime(QString const& mime) const override
    {
        return mime == "image/png" ? QStringLiteral("public.png") : QString {};
    }

    virtual QString mimeForUti(QString const& uti) const override
    {
        return uti == "public.png" ? QStringLiteral("image/png") : QString {};
    }

    virtual QVariant convertToMime(QString const&, QList<QByteArray> const& data, QString const&) const override
    {
        return data.isEmpty() ? QVariant {} : QVariant { data.first() };
    }

    virtual QList<QByteArray> convertFromMime(QString const&, QVariant const& data, QString const&) const override
    {
        return { data.toByteArray() };
    }
};
#endif

Application* Application::s_the = nullptr;

ErrorOr<NonnullOwnPtr<Application>> Application::create(Main::Arguments const& arguments, Optional<ByteString> ladybird_binary_path)
{
    auto application = adopt_own(*new Application);
    application->m_command_line = String::from_utf8_with_replacement_character(ByteString::join(' ', arguments.strings), String::WithBOMHandling::No);
    if (auto executable = Core::System::current_executable_path(); !executable.is_error()) {
        application->m_restart_command.executable = executable.release_value();
        // FIXME: Should we omit --new-window --private and its URLs so restarting doesn't reopen private windows?
        for (auto argument : arguments.strings.slice(1))
            application->m_restart_command.arguments.append(argument);
    }

    WebView::platform_init(move(ladybird_binary_path));
    application->m_arguments_for_qt = arguments;
    application->will_create_event_loop(application->m_arguments_for_qt);
    application->m_event_loop = &Core::EventLoop::initialize_for_current_thread();
    application->did_create_event_loop(*application->m_event_loop);
    TRY(application->connect_to_hub(arguments));
    return application;
}

#if defined(AK_OS_MACOS)
// What the Hub gets its end of the connection from. The thread that answers the Hub can outlive connecting.
struct HubBootstrap : public AtomicRefCounted<HubBootstrap> {
    IPC::TransportBootstrapMachServer server;
};
#endif

ErrorOr<ByteString> Application::hub_executable_path()
{
    for (auto const& path : TRY(WebView::get_paths_for_helper_process("ladybird-hub"sv))) {
#if defined(AK_OS_WINDOWS)
        if (FileSystem::exists(path))
            return path;
#else
        if (!Core::System::access(path, X_OK).is_error())
            return path;
#endif
    }
    return Error::from_string_literal("Unable to find the Hub");
}

Hub::UIInfo Application::current_ui_info() const
{
    Hub::UIInfo info;
    if (m_application)
        info.browser_shortcuts = browser_shortcuts();
    info.ui_font_family = ui_font_family();
    info.system_font_family = system_font_family();
    info.interface_color_scheme = interface_color_scheme();
    info.supports_picture_in_picture = supports_picture_in_picture();
    info.has_location_source = Core::GeolocationProvider::is_available();
    // NB: The Hub reads this before it first asks for a position, which is long before the UI's provider could tell it.
    if (info.has_location_source) {
        if (auto provider = Core::GeolocationProvider::create(); !provider.is_error())
            info.location_authorization = provider.value()->authorization();
    }
    info.has_translator = has_translator();
    info.has_spell_checker = m_spell_checker != nullptr;
    info.spell_checker_learns_for_every_tag = m_spell_checker && m_spell_checker->learns_for_every_tag();
    info.spell_checker_can_suggest = m_spell_checker && m_spell_checker->can_suggest();
    if (m_capture_authorizer) {
        info.microphone_authorization = m_capture_authorizer->authorization(WebView::CaptureDevice::Microphone);
        info.camera_authorization = m_capture_authorizer->authorization(WebView::CaptureDevice::Camera);
    }
    info.supports_selection_clipboard = supports_clipboard_type(ClipboardType::Selection);
    info.supports_system_menu_bar = supports_system_menu_bar();
    info.supports_vertical_tabs = supports_vertical_tabs();
    info.supports_private_browsing_windows = supports_private_browsing_windows();
    info.supports_client_side_window_decorations = supports_client_side_window_decorations();
    info.reports_scroll_momentum = platform_reports_scroll_momentum();
    info.scrolls_elastically = platform_scrolls_elastically();
    info.scrollbar_track_press_jumps = platform_scrollbar_track_press_jumps();
    info.scrollbars_always_shown = platform_scrollbars_always_shown();
    info.prefers_reduced_motion = platform_prefers_reduced_motion();
    info.prefers_more_contrast = platform_prefers_more_contrast();
    info.preferred_languages = platform_preferred_languages();
    info.presentation_gpu_device = platform_presentation_gpu_device();
    info.presentation_render_node = platform_presentation_render_node();
    info.presentation_drm_format_modifiers = platform_presentation_drm_format_modifiers();
    return info;
}

[[maybe_unused]] static bool user_wants_to_replace_unresponsive_browser()
{
    // Qt keeps the cursor theme that it finds when the pointer first enters a window, so read the settings before that.
    SystemAppearance::the();

    QMessageBox dialog;
    dialog.setStyleSheet(ChromeStyle::panel_button_style_sheet("QPushButton", ":default"));
    dialog.setIcon(QMessageBox::Warning);
    dialog.setText(QObject::tr(BROWSER_NAME " is already running, but it is not responding."));
    dialog.setInformativeText(QObject::tr("To open " BROWSER_NAME " with this profile, the " BROWSER_NAME " that is running must be closed first. What its pages have not saved will be lost."));
    auto* close_button = dialog.addButton(QObject::tr("Close " BROWSER_NAME), QMessageBox::DestructiveRole);
    dialog.setDefaultButton(dialog.addButton(QMessageBox::Cancel));
    // NB: Nothing else of this launch is on the screen yet, so the question has to be where the user sees it.
    dialog.setWindowFlag(Qt::WindowStaysOnTopHint);
    QTimer::singleShot(0, &dialog, [&dialog] {
        dialog.raise();
        dialog.activateWindow();
        QApplication::alert(&dialog);
    });
    dialog.exec();
    return dialog.clickedButton() == close_button;
}

ErrorOr<void> Application::connect_to_hub(Main::Arguments const& arguments)
{
    auto hub_path = TRY(hub_executable_path());
#if defined(AK_OS_LINUX)
    auto hub_executable = WebView::open_helper_executable(hub_path);
#endif

#if defined(LADYBIRD_HAS_TRANSLATOR)
    m_translator = create_platform_translator();
    // The Hub decides what to offer for each page, so it hears whenever a language's download starts or finishes.
    if (m_translator) {
        m_translator->on_languages_changed = [] {
            if (auto* hub = HubConnection::the_if_connected())
                hub->async_translator_languages_changed();
        };
    }
#endif
#if defined(AK_OS_MACOS)
    m_spell_checker = create_platform_spell_checker();
    m_capture_authorizer = make<CaptureAuthorizerMacOS>();
    m_default_browser = make<DefaultBrowserMacOS>();
#elif defined(AK_OS_LINUX)
    auto desktop_id = ByteString::formatted("{}.desktop", ak_byte_string_from_qstring(QGuiApplication::desktopFileName()));
    m_default_browser = make<DefaultBrowserLinux>(move(desktop_id));
#elif defined(AK_OS_WINDOWS)
    m_spell_checker = create_platform_spell_checker();
    m_capture_authorizer = make<CaptureAuthorizerWindows>();
    m_default_browser = make<DefaultBrowserWindows>();
#endif

    auto encoded_ui_info = TRY(IPC::encode_to_bytes(current_ui_info()));

    auto browser_arguments = arguments.strings.slice(1);
    auto options_end = Hub::LaunchArguments::inspect(browser_arguments).options_end;
    Vector<ByteString> hub_arguments;
    for (auto argument : browser_arguments)
        hub_arguments.append(argument);
#if defined(AK_OS_MACOS)
    // NB: When macOS launches the browser to open a URL or a file, such as a link clicked in another app, the URL is in a
    //     launch Apple event to this process, never in argv. The Hub opens it like a URL from the command line, and
    //     hands it to the browser already running for the profile, if there is one.
    hub_arguments.extend(take_urls_from_launch_apple_events());
#endif
    // The Hub treats everything after "--" as a URL, including any options added when retrying a launch.
    hub_arguments.insert(options_end++, ByteString::formatted("--ui-info={}", encode_hex(encoded_ui_info)));
    hub_arguments.insert(options_end++, ByteString::formatted("--ui-pid={}", Core::System::getpid()));

#if defined(AK_OS_MACOS)
    // NB: This must answer while the main thread waits for the Hub to initialize, so it answers on its own thread.
    //     Every round uses the same server, as its name cannot be registered again right after it was let go of.
    auto hub_bootstrap = adopt_ref(*new HubBootstrap);
    IPC::MachBootstrapListener bootstrap_listener { WebView::mach_server_name_for_process("Ladybird-UI"sv, Core::System::getpid()) };
    if (!bootstrap_listener.is_initialized())
        return Error::from_string_literal("Unable to start the Mach server for the Hub");
    bootstrap_listener.on_bootstrap_request = [hub_bootstrap](IPC::MachBootstrapListener::BootstrapRequest request) {
        if (auto result = hub_bootstrap->server.handle_bootstrap_request(request.pid, move(request.reply_port)); result.is_error())
            dbgln("Unable to bootstrap the Hub: {}", result.error());
    };
    hub_arguments.insert(options_end++, ByteString::formatted("--ui-mach-server={}", bootstrap_listener.server_port_name()));
#endif

    // NB: A browser that is already running for the profile takes what we were asked to open. One that does not answer
    //     can be ended to start in its place, which is for the user to decide.
    Optional<Hub::InitialState> initial_state;
    // NB: The user agrees to end the browser that they were asked about. One that started after that, as when another
    //     launch replaced the first one meanwhile, is not ended without asking again.
    Optional<UnixDateTime> replace_browser_from_before;
    while (!initial_state.has_value()) {
        auto round_arguments = hub_arguments;
        if (replace_browser_from_before.has_value())
            round_arguments.insert(options_end, ByteString::formatted("--replace-unresponsive-browser-from-before={}", replace_browser_from_before->milliseconds_since_epoch()));
        round_arguments.extend(s_urls_opened_before_browser_started);
        // NB: A browser that this round finds unresponsive was there before the round began.
        [[maybe_unused]] auto time_before_round = UnixDateTime::now();

        Core::ProcessSpawnOptions spawn_options {
            .name = "ladybird-hub"sv,
            .executable = hub_path,
            .arguments = round_arguments,
        };
#if defined(AK_OS_LINUX)
        if (hub_executable.is_valid())
            spawn_options.executable_fd = hub_executable.fd();
#endif

#if defined(AK_OS_MACOS)
        auto port_a_recv = TRY(Core::MachPort::create_with_right(Core::MachPort::PortRight::Receive));
        auto port_a_send = TRY(port_a_recv.insert_right(Core::MachPort::MessageRight::MakeSend));
        auto port_b_recv = TRY(Core::MachPort::create_with_right(Core::MachPort::PortRight::Receive));
        auto port_b_send = TRY(port_b_recv.insert_right(Core::MachPort::MessageRight::MakeSend));

        // The Hub may receive startup messages before it has constructed its transport.
        IPC::Transport::raise_receive_queue_limit(port_b_recv);

        auto transport = TRY(IPC::Transport::create(move(port_a_recv), move(port_b_send)));

        Optional<Core::Process> spawned_process;
        {
            MutexLocker child_registration_locker(hub_bootstrap->server.child_registration_lock());
            spawned_process = TRY(Core::Process::spawn(spawn_options));
            hub_bootstrap->server.register_child_transport(spawned_process->pid(), IPC::TransportBootstrapMachPorts { move(port_b_recv), move(port_a_send) });
        }
        auto process = spawned_process.release_value();
#elif defined(AK_OS_WINDOWS)
        auto channel = TRY(Core::System::duplex_pipe());
        auto broker_channel = TRY(Core::System::duplex_pipe());

        spawn_options.inherited_handles.append({ "ipc"sv, channel[1] });
        spawn_options.inherited_handles.append({ "ui-handle-broker"sv, broker_channel[0] });
        spawn_options.new_process_group = true;
        spawn_options.without_console = GetConsoleWindow() == nullptr;
        auto process = TRY(Core::Process::spawn(spawn_options));
        channel[1].close();
        broker_channel[0].close();

        IPC::HandleBroker::install(TRY(IPC::HandleBrokerClient::create(move(broker_channel[1]))));
        auto transport_or_error = IPC::Transport::adopt_pipe(move(channel[0]));
        if (transport_or_error.is_error()) {
            m_exit_status_if_done = TRY(process.wait_for_termination());
            return {};
        }
        auto transport = transport_or_error.release_value();
#else
        auto sockets = TRY(Core::System::socketpair(AF_LOCAL, SOCK_STREAM | SOCK_CLOEXEC, 0));

        spawn_options.inherited_handles.append({ "ipc"sv, sockets[1] });
        auto process = TRY(Core::Process::spawn(spawn_options));
        sockets[1].close();

        auto transport = TRY(IPC::Transport::adopt_socket(move(sockets[0])));
#endif
        m_hub_connection = adopt_ref(*new HubConnection(move(transport)));

        // The Hub can find that there is nothing for us to do, as when another process has this profile and takes our
        // URLs, or when asked for its usage. It ends right away then, and how it ended is how we end.
        auto state_or_error = m_hub_connection->try_initialize();
        if (!state_or_error.is_error()) {
            initial_state = state_or_error.release_value();
            m_restart_command.hub = move(process);
            break;
        }

        m_hub_connection = nullptr;
        auto exit_status = TRY(process.wait_for_termination());
#if !defined(AK_OS_WINDOWS)
        // FIXME: Ask on Windows as well, once the Hub can end an unresponsive browser there.
        if (exit_status == WebView::BrowserProcess::unresponsive_browser_exit_status) {
            if (user_wants_to_replace_unresponsive_browser()) {
                replace_browser_from_before = time_before_round;
                continue;
            }
        }
#endif
        m_exit_status_if_done = exit_status;
        return {};
    }
    auto state = initial_state.release_value();
    m_hub_connection->did_initialize(move(state.new_tab_page_override));

    m_settings = adopt_own(*new WebView::Settings(WebView::Settings::create_from_json(state.settings_json)));
    create_session_store(state.data_directory, state.persists_sessions);
    create_history_store(state.data_directory, state.uses_sql_database);
    m_bookmark_store = make<WebView::BookmarkStore>(WebView::BookmarkStore::create(LexicalPath::join(state.config_directory, "Bookmarks.json"sv).string(), *m_favicon_store));

    m_browser_options.disable_sandbox = state.sandbox_is_disabled ? WebView::DisableSandbox::Yes : WebView::DisableSandbox::No;
    WebView::CrashReport::set_sandbox_is_disabled(m_browser_options.disable_sandbox);

    // NB: Reports stay in files, which both of us read. This process keeps its own for when it crashes, and the next
    //     launch recovers that the same as one of the Hub's.
    auto& crash_report_store = WebView::CrashReportStore::the();
    crash_report_store.set_directory(move(state.crash_report_directory));
    if (auto result = crash_report_store.initialize_browser_crash_handler(); result.is_error())
        warnln("Could not prepare UI crash reporting: {}", result.error());

    m_browser_options.urls = move(state.urls);
    m_browser_options.raw_urls = move(state.raw_urls);
    m_browser_options.new_window = state.new_window;
    m_browser_options.devtools_port = state.devtools_port;
    if (state.devtools_enabled)
        m_devtools_port = state.devtools_port;
    m_gpu_painting_enabled = state.gpu_painting_enabled;
    m_profile_is_temporary = state.profile_is_temporary;
#if defined(AK_OS_MACOS)
    set_profile_application_icon(state.profile_identifier, state.profile_identity, state.profile_is_temporary);
#endif

    RemoteDownloads::the().set_has_detached_downloads(state.has_detached_downloads);
    RemoteDownloads::the().set_downloads(state.downloads);

    initialize_platform_actions({
        .user_agent = move(state.user_agent),
        .navigator_compatibility_mode = state.navigator_compatibility_mode,
        .scripting_enabled = state.scripting_enabled,
        .blocks_pop_ups = state.blocks_pop_ups,
        .devtools_enabled = state.devtools_enabled,
    });

    WebView::ReportSubmission::set_post_function([](auto const& url, auto headers, auto body, auto on_response) -> Function<void()> {
        return HubConnection::the().post_report(url, move(headers), move(body), [on_response = move(on_response)](auto response) {
            on_response({ .had_network_error = response.had_network_error, .response_code = response.response_code, .headers = move(response.headers), .body = move(response.body) });
        });
    });

#if defined(AK_OS_MACOS)
    // NB: The system tells of this through the run loop, and only this process has one.
    if (!Core::Environment::has("TZ"sv)) {
        m_time_zone_watcher = TRY(Core::TimeZoneWatcher::create());
        m_time_zone_watcher->on_time_zone_changed = [] {
            if (auto* hub = HubConnection::the_if_connected())
                hub->async_system_time_zone_changed();
        };
    }
#endif

    // NB: The user can give the browser the microphone or the camera in the system settings at any time, and comes back
    //     to the browser after doing it.
    if (m_capture_authorizer) {
        QObject::connect(qGuiApp, &QGuiApplication::applicationStateChanged, [this](Qt::ApplicationState state) {
            if (state != Qt::ApplicationActive)
                return;
            auto* hub = HubConnection::the_if_connected();
            if (!hub)
                return;
            for (auto device : { WebView::CaptureDevice::Microphone, WebView::CaptureDevice::Camera })
                hub->async_capture_authorization_changed(device, m_capture_authorizer->authorization(device));
        });
    }

    // The user can choose another default browser in the system settings at any time, and comes back to the browser
    // after doing it.
    if (m_default_browser) {
        m_default_browser->on_status_change = [this] {
            if (auto* hub = HubConnection::the_if_connected())
                hub->async_default_browser_status_changed(m_default_browser->status());
        };
        QObject::connect(qGuiApp, &QGuiApplication::applicationStateChanged, [this](Qt::ApplicationState state) {
            if (state == Qt::ApplicationActive)
                m_default_browser->refresh();
        });
        m_default_browser->refresh();
    }

    // NB: The UI info holds the interface color scheme, which changes with the interface theme as well as with the
    //     system's appearance. The views take it from the Hub only after this, as they update their palettes later.
    auto send_ui_info = [this] {
        if (auto* hub = HubConnection::the_if_connected())
            hub->async_ui_info_changed(current_ui_info());
    };
    QObject::connect(&SystemAppearance::the(), &SystemAppearance::changed, send_ui_info);
    QObject::connect(&SystemAppearance::the(), &SystemAppearance::interface_appearance_changed, send_ui_info);
    QObject::connect(&SystemAppearance::the(), &SystemAppearance::reduced_motion_changed, send_ui_info);
    QObject::connect(&SystemAppearance::the(), &SystemAppearance::contrast_changed, send_ui_info);
    // Pages take the font of system-ui from the application font, which can arrive from the desktop's settings portal
    // after startup.
    QObject::connect(&SystemAppearance::the(), &SystemAppearance::interface_font_changed, send_ui_info);
    // The Hub may have started with what we told it before a change that came in the meantime.
    send_ui_info();
    s_browser_has_started = true;
    return {};
}

Vector<WebView::ProcessSnapshot> Application::process_snapshots()
{
    auto response = HubConnection::the().send_sync_but_allow_failure<Messages::HubServer::ProcessSnapshots>();
    auto snapshots = response ? response->take_processes() : Vector<WebView::ProcessSnapshot> {};

    // NB: The Hub knows the processes that it launched. Only this one can always tell how it is doing itself.
    if (m_ui_process_statistics.processes.is_empty()) {
        auto process_info = make<Core::Platform::ProcessInfo>(Core::System::getpid());
#if defined(AK_OS_MACH)
        mach_port_t task_name_port = MACH_PORT_NULL;
        VERIFY(task_get_special_port(mach_task_self(), TASK_NAME_PORT, &task_name_port) == KERN_SUCCESS);
        process_info->task_name_port = Core::MachPort::adopt_right(task_name_port, Core::MachPort::PortRight::Send);
#endif
        m_ui_process_statistics.processes.append(move(process_info));
    }
    if (auto result = Core::Platform::update_process_statistics(m_ui_process_statistics); result.is_error())
        dbgln("Unable to update the UI's process statistics: {}", result.error());

    auto const& statistics = *m_ui_process_statistics.processes.first();
    WebView::ProcessSnapshot snapshot;
    snapshot.child_id = NumericLimits<u64>::max();
    snapshot.pid = statistics.pid;
    snapshot.type = WebView::ProcessType::UI;
    snapshot.cpu_percent = statistics.cpu_percent;
    // NB: Where the statistics count memory that this process has freed, leave that out as the Hub does for its
    //     processes, with the same times. That walks every page of this process, so it is measured off the main
    //     thread for the next time.
    static constexpr auto measurement_interval = AK::Duration::from_seconds(2);
    static constexpr auto measurement_lifetime = AK::Duration::from_seconds(6);
    auto measurement_age = m_ui_memory_in_use->measured_at.map([](auto time) { return MonotonicTime::now() - time; });
    auto is_measured = measurement_age.has_value() && (*measurement_age <= measurement_lifetime || m_ui_memory_in_use->is_pending);
    snapshot.memory_usage_bytes = is_measured ? m_ui_memory_in_use->bytes.value_or(statistics.memory_usage_bytes) : statistics.memory_usage_bytes;
    snapshots.append(move(snapshot));

    auto is_due = !measurement_age.has_value() || *measurement_age > measurement_interval;
    if (Core::Platform::attributed_memory_counts_freed_memory && is_due && !m_ui_memory_in_use->is_pending) {
        auto thread = Threading::Thread::construct("Memory use"sv, [pid = statistics.pid, memory = m_ui_memory_in_use, event_loop = Core::EventLoop::current_weak()] mutable -> intptr_t {
            auto bytes = Core::Platform::attributed_memory_in_use_bytes(pid);
            event_loop->deferred_invoke([bytes, memory = move(memory)] {
                memory->bytes = bytes;
                memory->measured_at = MonotonicTime::now();
                memory->is_pending = false;
            });
            return 0;
        });
        if (!thread->try_start().is_error()) {
            thread->detach();
            m_ui_memory_in_use->is_pending = true;
        }
    }
    return snapshots;
}

bool Application::has_translator() const { return m_translator != nullptr; }
Optional<int> Application::exit_status_if_done() const { return m_exit_status_if_done; }

ErrorOr<int> Application::execute()
{
    auto exit_code = m_event_loop->exec();
    FileDialog::destroy_all();
    return exit_code;
}

class Application::ActionSettingsObserver final : public WebView::SettingsObserver {
    AK_ALLOC_WITH_KMALLOC;

public:
    explicit ActionSettingsObserver(Application& application)
        : WebView::SettingsObserver(Application::settings())
        , m_application(application)
    {
    }

private:
    virtual void appearance_changed() override
    {
        m_application.m_toggle_menu_bar_action->setChecked(Application::settings().appearance().show_menu_bar);
        m_application.update_website_color_scheme_actions();
    }

    virtual void tab_settings_changed() override
    {
        m_application.update_vertical_tabs_action();
    }

    virtual void config_variable_changed(WebView::ConfigVariableID variable) override
    {
        auto& settings = Application::settings();

        switch (variable) {
        case WebView::ConfigVariableID::ShowAdvancedDebugMenu:
            m_application.m_debug_menu->menuAction()->setVisible(settings.config_variable_as_bool(WebView::ConfigVariableID::ShowAdvancedDebugMenu));
            break;
        case WebView::ConfigVariableID::ShowTabPerformanceMonitor:
            m_application.m_show_tab_performance_monitor_action->setChecked(settings.config_variable_as_bool(WebView::ConfigVariableID::ShowTabPerformanceMonitor));
            break;
#if defined(AK_OS_MACOS)
        case WebView::ConfigVariableID::IgnorePointerInBackgroundWindows:
            appkit_background_window_pointer_setting_changed();
            break;
#endif
        default:
            break;
        }
    }

    Application& m_application;
};

Application::Application()
{
    s_the = this;
}

BackgroundTabLoader& Application::background_tab_loader()
{
    if (!s_the->m_background_tab_loader)
        s_the->m_background_tab_loader = make<BackgroundTabLoader>();
    return *s_the->m_background_tab_loader;
}

Application::~Application()
{
    // NB: The application tears down its processes as it goes, which must happen after the QApplication is gone, and
    //     with nothing left here to call back into.
    ScopeGuard tear_down_hub = [this] {
#if !defined(AK_OS_WINDOWS)
        // No event loop runs the handlers during teardown, so a signal from here on takes its default action again.
        for (auto handler : m_session_signal_handlers)
            Core::EventLoop::unregister_signal(handler);
#endif

        // Only a normal exit gets this far, after every window is gone. A crash, or the Hub going away, ends this
        // process at once, so it never records a clean exit.
        if (m_session_store) {
            m_session_store->flush_dirty_state();
            auto after_exit = SessionStore::AfterExit::KeepPinnedTabs;
            if (m_restart != Restart::None)
                after_exit = SessionStore::AfterExit::Restart;
            else if (Application::settings().restore_previous_session())
                after_exit = SessionStore::AfterExit::KeepEverything;
            m_session_store->mark_clean_exit(after_exit);
        }

        // NB: The views go along with the windows that showed them, and their timers need the QApplication.
        m_media_session_platform_backend = nullptr;
        m_action_settings_observer = nullptr;
        m_application_menu_owner = nullptr;
        // NB: The loader's timers need the QApplication too.
        m_background_tab_loader = nullptr;
        // A signal can end the event loop while a save dialog is still open.
        if (m_hub_connection)
            m_hub_connection->release_download_path_quit_lock();
        m_application = nullptr;

        // Messages that arrived while quitting hold on to the connection until an event loop handles them, which none
        // does anymore. Closing it lets the Hub end now, which a restart waits for.
        if (m_hub_connection)
            m_hub_connection->transport().close();
        m_hub_connection = nullptr;
        s_the = nullptr;
    };

    // NB: A run stopped by a signal leaves its windows open for the next launch to recover. Their pages must still go
    //     before the QApplication does, since the processes torn down after it end their navigations, which updates
    //     their widgets.
    if (!m_application)
        return;
    Vector<QPointer<QWidget>> windows;
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (is<HubWindow>(widget))
            windows.append(widget);
    }
    for (auto& window : windows)
        delete window.data();

    // A Picture-in-Picture window is a widget too, so it must also go before the QApplication does.
    m_picture_in_picture_windows.clear();
}

static void place_beside_browser_window_or_over_its_top_right_corner(QWidget& window, QWidget const& browser_window)
{
    constexpr int GAP = 12;
    auto browser_frame = browser_window.frameGeometry();
    auto window_size = window.size();
    auto screen = browser_window.screen()->availableGeometry();
    auto x = browser_frame.right() + GAP;
    if (x + window_size.width() > screen.right())
        x = browser_frame.right() - window_size.width() - GAP;
    window.move(x, browser_frame.top() + GAP);
}

void Application::set_shows_compositor_layers(bool shows)
{
    HubConnection::the().async_set_shows_compositor_layers(shows);
    if (!shows) {
        if (m_compositor_layers_window)
            m_compositor_layers_window->hide();
        return;
    }
    if (!m_compositor_layers_window) {
        m_compositor_layers_window = make<CompositorLayersWindow>(CompositorLayersWindow::Source {
            .layers_of_active_tab = [this]() -> Optional<Compositing::CompositorLayersDescription> {
                if (auto* tab = active_tab())
                    return tab->compositor_layers();
                return {};
            },
            .set_layer_hidden_in_active_tab = [this](u64 layer_id, bool hidden) {
                if (auto* tab = active_tab(); tab && tab->is_loaded())
                    tab->view().set_compositor_layer_hidden(layer_id, hidden); },
            .set_selected_layers_in_active_tab = [this](Vector<u64> layer_ids) {
                if (auto* tab = active_tab(); tab && tab->is_loaded())
                    tab->view().set_selected_compositor_layers(AK::move(layer_ids)); },
            .set_hovered_layer_in_active_tab = [this](Optional<u64> layer_id) {
                if (auto* tab = active_tab(); tab && tab->is_loaded())
                    tab->view().set_hovered_compositor_layer(layer_id); },
            .show_only_layers_in_active_tab = [this](Vector<u64> layer_ids) {
                if (auto* tab = active_tab(); tab && tab->is_loaded())
                    tab->view().show_only_compositor_layers(AK::move(layer_ids)); },
            .show_all_layers_in_active_tab = [this] {
                if (auto* tab = active_tab(); tab && tab->is_loaded())
                    tab->view().show_all_compositor_layers(); },
            .reset_raster_counts_in_active_tab = [this] {
                if (auto* tab = active_tab(); tab && tab->is_loaded())
                    tab->view().reset_compositor_layer_raster_counts(); },
            .start_picking_layer_in_active_tab = [this](CompositorLayerPicker picker) {
                auto* tab = active_tab();
                if (!tab || !tab->is_loaded())
                    return false;
                m_view_picking_compositor_layer = &tab->view();
                tab->view().start_compositor_layer_picker(AK::move(picker));
                return true; },
            .stop_picking_layer_in_active_tab = [this] {
                if (m_view_picking_compositor_layer)
                    m_view_picking_compositor_layer->stop_compositor_layer_picker();
                m_view_picking_compositor_layer = nullptr; },
        });
        m_compositor_layers_window->on_close = [] {
            Application::the().m_show_compositor_layers_action->setChecked(false);
            HubConnection::the().async_set_shows_compositor_layers(false);
        };
        if (auto* browser_window = active_window_if_any())
            place_beside_browser_window_or_over_its_top_right_corner(*m_compositor_layers_window, *browser_window);
    }
    m_compositor_layers_window->show();
    m_compositor_layers_window->raise();
}

void Application::show_process_manager()
{
    if (!m_process_manager_window) {
        m_process_manager_window = make<ProcessManagerWindow>(ProcessManagerWindow::Source {
            .take_snapshots = [this] { return process_snapshots(); },
            .end_process = [](u64 child_id) { return HubConnection::the().terminate_process(child_id); },
            .favicon_hash = [](WebView::ProcessPageSnapshot const& page) -> Optional<String> {
                if (auto* view = RemoteView::find(page.view_id))
                    return view->favicon_hash();
                return {};
            },
            .favicon_png = [](String const& favicon_hash) {
                // NB: A private window's favicons are in a store of their own, which the hash finds as well.
                if (auto png = favicon_store(WebView::IsPrivate::No).favicon_png(favicon_hash); png.has_value())
                    return png;
                return favicon_store(WebView::IsPrivate::Yes).favicon_png(favicon_hash); },
        });
#if defined(AK_OS_MACOS)
        // The traffic lights are centered in the Task Manager's title bar, which is 52 px tall.
        m_process_manager_window->on_title_bar_change = [window = m_process_manager_window.ptr()] {
            hide_appkit_window_title(*window);
            offset_appkit_window_controls(*window, 3, 10);
        };
        m_process_manager_window->on_title_bar_drag = [window = m_process_manager_window.ptr()] {
            return start_appkit_window_drag(*window);
        };
#endif
    }
    m_process_manager_window->show();
    m_process_manager_window->raise();
    m_process_manager_window->activateWindow();
}

void Application::initialize_platform_actions(PageOptions const& options)
{
    m_settings->on_persist = [this] {
        auto* hub = HubConnection::the_if_connected();
        if (!hub)
            return;
        if (auto changes = m_settings->take_changes_for_hub(); changes.has_value())
            hub->async_update_settings(changes->id, move(changes->json));
    };
    m_settings->on_private_force_dark_change = [](String const& host, Optional<bool> enabled) {
        if (auto* hub = HubConnection::the_if_connected())
            hub->async_set_private_force_dark_for_host(host, enabled);
    };
#if defined(LADYBIRD_HAS_SPARKLE)
    m_software_updater = SoftwareUpdater::create();
    m_software_updater->on_will_relaunch = [this] {
        m_restart = Restart::ByUpdater;
    };
#elif defined(AK_OS_LINUX)
    watch_for_replaced_installation();
#endif

    m_bookmarks = make<Bookmarks>(*m_bookmark_store);

    m_web_ui_pages = make<WebUIPages>();
    m_web_ui_pages->register_page("bookmarks"_string, "Bookmarks"_string, [](u64 web_ui_id, u64, WebView::IsPrivate) -> NonnullOwnPtr<WebUIPage> {
        return make<BookmarksPage>(web_ui_id);
    });
    m_web_ui_pages->register_page("history"_string, "History"_string, [](u64 web_ui_id, u64, WebView::IsPrivate is_private) -> NonnullOwnPtr<WebUIPage> {
        return make<HistoryPage>(web_ui_id, is_private);
    });
    m_web_ui_pages->register_page("downloads"_string, "Downloads"_string, [](u64 web_ui_id, u64, WebView::IsPrivate is_private) -> NonnullOwnPtr<WebUIPage> {
        return make<DownloadsPage>(web_ui_id, is_private);
    });
    m_web_ui_pages->register_page("version"_string, "Version"_string, [](u64 web_ui_id, u64, WebView::IsPrivate) -> NonnullOwnPtr<WebUIPage> {
        return make<VersionPage>(web_ui_id);
    });
    m_web_ui_pages->register_page("devtools"_string, "Developer Tools"_string, [](u64 web_ui_id, u64 view_id, WebView::IsPrivate) {
        return DevToolsPane::create_page(web_ui_id, view_id);
    });

    if (m_application) {
        m_application_menu_owner = make<QWidget>();
        create_application_actions(options);

        m_action_settings_observer = make<ActionSettingsObserver>(*this);

#if defined(AK_OS_MACOS)
        auto& qapplication = static_cast<LadybirdQApplication&>(*m_application);
        qapplication.create_application_menu_bar();
        qapplication.create_dock_menu();
#endif
    }
}

#if defined(AK_OS_WINDOWS)
// Windows reports Segoe UI as the font for messages, which is the one Qt takes. Adjust how Qt draws it, or replace it
// with the font that Windows 11 draws its own interface with. A font that the user or the language of the system chose
// stays.
static void adjust_interface_font()
{
    auto font = QApplication::font();
    if (font.family() != QStringLiteral("Segoe UI"))
        return;

    if (qFuzzyCompare(qApp->devicePixelRatio(), 1.0)) {
        // At a scale of 100%, Qt draws small text in the classic GDI mode by default, which rounds the advance of each
        // glyph to whole pixels. That pushes letters into each other, such as the dot of an "i" into the hook of an "f"
        // before it. Hint only vertically to keep the advances of the font. Qt already does so for small text at other
        // scales.
        //
        // Note that Segoe UI Variable is not used at this scale, as its hints place the dot of an "i" a pixel above the
        // "f" at the size of the address field.
        font.setHintingPreference(QFont::PreferVerticalHinting);
    } else if (auto const family = QStringLiteral("Segoe UI Variable"); QFontDatabase::hasFamily(family)) {
        // The optical size is that of the "Segoe UI Variable Text" family. Qt only finds the regular and bold weights
        // in that family, and would draw semibold text in bold.
        font.setFamily(family);
        font.setVariableAxis(QFont::Tag("opsz"), 10.5f);
    }

    QApplication::setFont(font);
}
#endif

void Application::will_create_event_loop(Main::Arguments& arguments)
{
    Core::EventLoopManager::install(*new EventLoopManagerQt);
#if !defined(Q_OS_MACOS) && !defined(Q_OS_WIN)
    // Prevent any competing AT-SPI2 bridge from attaching to our process. On GNOME/Fedora, Qt loads the libqgtk3
    // platform-theme plugin by default — which pulls in libgtk-3 via DT_NEEDED. Once libgtk-3 is loaded, its init
    // calls atk_bridge_adaptor_init(). And that registers an ATK app on the shared AT-SPI2 bus under *our* D-Bus
    // name, hijacking it from QSpiAccessibleBridge. AT clients then see a GTK app with zero accessible children
    // (because ATK has no widgets to expose in a Qt app) — and our entire accessibility tree is unreachable.
    //
    // So, we set NO_AT_BRIDGE=1 here — before libgtk-3 is loaded – to tell GTK's init code to skip the atk-bridge
    // registration. The library is still linked, but the hijack doesn't happen; AT-SPI2 queries reach Qt's bridge
    // (and therefore our WebContentViewAccessible) normally. Firefox's toolkit/xre/nsAppRunner.cpp does the same.
    qputenv("NO_AT_BRIDGE", "1");
#endif
    m_application = make<LadybirdQApplication>(arguments);
#if defined(AK_OS_WINDOWS)
    adjust_interface_font();
#endif
    // NB: Qt names the application after its executable by default, but accessibility tools and window managers know
    //     it by this name.
    QCoreApplication::setApplicationName(QStringLiteral("Ladybird"));
    WebView::set_ui_toolkit_for_reports("Qt"_string, MUST(String::from_utf8(StringView { qVersion(), strlen(qVersion()) })), ak_string_from_qstring(QGuiApplication::platformName()));
#if defined(AK_OS_MACOS)
    // NB: Qt owns its converters, and deletes them along with the QApplication.
    new PNGMimeConverter;
#endif
#if defined(AK_OS_LINUX)
    QGuiApplication::setDesktopFileName(QStringLiteral("org.ladybird.Ladybird"));
    Ladybird::clip_translucent_windows_that_cannot_blend();
#endif
#if !defined(Q_OS_MACOS) && !defined(Q_OS_WIN)
    install_orca_scripts();
#endif
}

void Application::did_create_event_loop(Core::EventLoop& event_loop)
{
#if defined(AK_OS_LINUX)
    Ladybird::initialize_external_url_handler(event_loop);
#endif
#if defined(AK_OS_MACOS)
    Ladybird::on_scrollbar_track_press_behavior_change([] {
        if (auto* hub = HubConnection::the_if_connected())
            hub->async_ui_info_changed(Application::the().current_ui_info());
    });
    Ladybird::on_scrollbar_visibility_change([] {
        if (auto* hub = HubConnection::the_if_connected())
            hub->async_ui_info_changed(Application::the().current_ui_info());
    });
#endif
    static_cast<EventLoopImplementationQt&>(event_loop.impl()).set_main_loop();
}

Optional<String> Application::ui_font_family() const
{
    if (!m_application)
        return {};
    return ak_string_from_qstring(QGuiApplication::font().family());
}

// The widgets' palette follows the interface theme, and the system's appearance when the theme follows the system.
Web::CSS::PreferredColorScheme Application::interface_color_scheme() const
{
    return Theme::is_dark() ? Web::CSS::PreferredColorScheme::Dark : Web::CSS::PreferredColorScheme::Light;
}

// Bookmarking the page from the menu or its shortcut does what the star in the address field does.
void Application::show_bookmark_popover()
{
    if (auto* tab = active_tab())
        tab->show_bookmark_popover();
}

bool Application::platform_reports_scroll_momentum() const
{
    // Only Qt on macOS sends momentum scroll events.
    if (!m_application)
        return true;
    return QGuiApplication::platformName() == QStringLiteral("cocoa");
}

bool Application::platform_scrolls_elastically() const
{
    // Only Qt on macOS reports the end of every touchpad gesture, and there scrollers are expected to bounce.
    if (!m_application)
        return false;
    return QGuiApplication::platformName() == QStringLiteral("cocoa");
}

bool Application::platform_scrollbar_track_press_jumps() const
{
#if defined(AK_OS_MACOS)
    if (!m_application)
        return false;
    return scrollbar_track_press_jumps();
#else
    return false;
#endif
}

bool Application::platform_scrollbars_always_shown() const
{
#if defined(AK_OS_MACOS)
    return scrollbars_always_shown();
#else
    return false;
#endif
}

bool Application::platform_prefers_reduced_motion() const
{
    return SystemAppearance::prefers_reduced_motion();
}

bool Application::platform_prefers_more_contrast() const
{
    return Theme::has_increased_contrast();
}

Vector<String> Application::platform_preferred_languages() const
{
    // The system's UI languages, most preferred first, as BCP 47 tags ("en-US", then "en").
    Vector<String> languages;
    for (auto const& language : QLocale::system().uiLanguages())
        languages.append(ak_string_from_qstring(language));
    return languages;
}

Optional<Gfx::GpuDeviceIdentity> Application::platform_presentation_gpu_device() const
{
#ifdef LADYBIRD_QT_USE_VULKAN_WINDOW
    return PageHost::presentation_gpu_device();
#else
    return {};
#endif
}

Optional<Gfx::DrmRenderNode> Application::platform_presentation_render_node() const
{
#ifdef LADYBIRD_QT_USE_VULKAN_WINDOW
    return PageHost::presentation_render_node();
#else
    return {};
#endif
}

Vector<u64> Application::platform_presentation_drm_format_modifiers() const
{
#ifdef LADYBIRD_QT_USE_VULKAN_WINDOW
    return PageHost::presentation_drm_format_modifiers();
#else
    return {};
#endif
}

// On macOS and Windows, WebContent has the system resolve system-ui, so the system font family is not sent there.
Optional<String> Application::system_font_family() const
{
#if defined(AK_OS_MACOS) || defined(AK_OS_WINDOWS)
    return {};
#else
    return ui_font_family();
#endif
}

BrowserWindow& Application::new_window(Vector<URL::URL> const& initial_urls, WindowConfiguration const& configuration, BrowserWindow::IsPopupWindow is_popup_window, WebView::IsPrivate is_private, Optional<u64> hub_view_id, ShowWindow show_window, Optional<Web::HTML::PreparedNavigationDescriptor> initial_navigation, Function<void(BrowserWindow&)> const& arrange)
{
    auto* window = new BrowserWindow(initial_urls, is_popup_window, is_private, hub_view_id);
    // NB: The Hub hears of the window once, as it shows, with its tabs and its frame as arrange() left them.
    auto batch = window->batch_reports_to_hub();

    if (configuration.allow_scripts_to_close_initial_tabs)
        window->for_each_tab([](Tab& tab) { tab.view().allow_scripts_to_close(); });

    auto should_focus_location_editor = initial_urls.size() == 1 && initial_urls.first() == Application::settings().new_tab_page_url();
    if (should_focus_location_editor) {
        if (auto* tab = window->current_tab())
            tab->set_url_is_hidden(true);
    }

    present_window(*window, configuration, show_window);

    size_t initial_url_index = 0;
    window->for_each_tab([&](Tab& tab) {
        if (initial_url_index >= initial_urls.size())
            return;
        auto const& url = initial_urls[initial_url_index];
        window->tab_widget().prepare_hidden_tab_for(tab, url);
        if (initial_url_index++ == 0 && initial_navigation.has_value())
            tab.view().load(initial_navigation.release_value());
        else
            tab.navigate(url);
    });
    if (arrange)
        arrange(*window);

    if (should_focus_location_editor && show_window == ShowWindow::Yes) {
        QTimer::singleShot(0, window, [window] {
            if (auto* tab = window->current_tab())
                tab->focus_location_editor();
        });
    }
    return *window;
}

static void show_in_front(HubWindow& window, WindowConfiguration const& configuration)
{
    auto& widget = window.widget();
    close_popups_of_other_windows(widget);

    if (configuration.maximized == true)
        widget.showMaximized();
    else
        widget.show();

    widget.activateWindow();
    widget.raise();
}

void Application::present_window(BrowserWindow& window, WindowConfiguration const& configuration, ShowWindow show_window, RestoredSessionWindow const* restored)
{
    set_active_window(window);
    QObject::connect(&window, &QObject::destroyed, m_application.ptr(), [this, window = &window] {
        if (m_active_window == window)
            m_active_window = nullptr;
    });

    window.set_window_rect(configuration.x, configuration.y, configuration.width, configuration.height);
    if (restored)
        window.restore_tabs(restored->tabs, restored->active_tab_index);
    if (show_window == ShowWindow::Yes) {
        show_in_front(window, configuration);

        if (m_openssl_mismatch_awaiting_window.has_value())
            show_openssl_mismatch_card(window);
    }
}

ExtensionWindow& Application::open_extension_window(URL::URL const& url, String const& extension_name, WindowConfiguration const& configuration)
{
    auto* window = new ExtensionWindow(qstring_from_ak_string(extension_name), url);
    if (configuration.allow_scripts_to_close_initial_tabs)
        window->view().allow_scripts_to_close();
    window->set_window_rect(configuration.x, configuration.y, configuration.width, configuration.height);
    show_in_front(*window, configuration);
    window->view().load_from_user_input(url);
    return *window;
}

SessionLaunchPolicy Application::launch_restore_policy() const
{
    // Without the setting, only pinned tabs come back; with it, every window and tab does.
    if (Application::settings().restore_previous_session())
        return SessionLaunchPolicy::Everything;
    return SessionLaunchPolicy::PinnedOnly;
}

void Application::create_session_store(ByteString const& data_directory, bool persists_sessions)
{
    auto session_store = [&]() -> ErrorOr<NonnullOwnPtr<SessionStore>> {
        if (!persists_sessions)
            return SessionStore::create();

        // Fall back without modifying the existing Sessions database.
        auto session_database = TRY(Database::Database::create(data_directory, "Sessions"sv, { .foreign_keys = Database::Database::ForeignKeys::Yes }));
        if (TRY(SessionStore::migrate_schema(session_database)) != Database::MigrationOutcome::Success)
            return Error::from_string_literal("Sessions database was created by a newer Ladybird version");
        return SessionStore::create(session_database, launch_restore_policy());
    }();
    if (session_store.is_error()) {
        dbgln("Sessions will not be persisted this session: {}", session_store.error());
        m_session_store = SessionStore::create();
    } else {
        m_session_store = session_store.release_value();
    }

    m_session_store->on_closed_units_changed = [this] {
        on_recently_closed_entries_changed();
    };

#if !defined(AK_OS_WINDOWS)
    // A run stopped by SIGINT or SIGTERM ends like a quit, rather than like a crash: It saves the session, leaves its
    // windows for the next launch to recover, and records a clean exit. The Hub hears of a signal sent to it alone, and
    // passes it on.
    if (m_session_store->is_persistent()) {
        for (auto signal_number : { SIGINT, SIGTERM }) {
            m_session_signal_handlers.append(Core::EventLoop::register_signal(signal_number, [this](int) {
                quit_for_signal();
            }));
        }
    }
#endif
}

void Application::create_history_store(ByteString const& data_directory, bool uses_sql_database)
{
    auto create_autocomplete_service = [&](Optional<ByteString> history_database_directory) {
        m_autocomplete_service = make<WebView::AutocompleteService>(Core::EventLoop::current(), move(history_database_directory));
    };

    if (!uses_sql_database) {
        m_favicon_store = WebView::FaviconStore::create();
        m_history_store = WebView::HistoryStore::create_disabled();
        create_autocomplete_service({});
        return;
    }

    auto created = [&]() -> ErrorOr<bool> {
        // The History database is shared by the favicon and history stores. Preflight both before applying either
        // migration so a database that is too new remains untouched.
        auto database = TRY(Database::Database::create(data_directory, "History"sv));
        auto favicons_outcome = TRY(WebView::FaviconStore::migrate_schema(database, Database::MigrationMode::CheckOnly));
        auto history_outcome = TRY(WebView::HistoryStore::migrate_schema(database, Database::MigrationMode::CheckOnly));
        if (favicons_outcome != Database::MigrationOutcome::Success || history_outcome != Database::MigrationOutcome::Success)
            return false;
        if (TRY(WebView::FaviconStore::migrate_schema(database)) != Database::MigrationOutcome::Success)
            return false;
        if (TRY(WebView::HistoryStore::migrate_schema(database)) != Database::MigrationOutcome::Success)
            return false;
        m_favicon_store = TRY(WebView::FaviconStore::create(database));
        m_history_store = TRY(WebView::HistoryStore::create(database));
        return true;
    }();
    if (!created.is_error() && created.value()) {
        m_should_remove_unreferenced_favicons = true;
        // NB: The omnibox reads the history on a thread of its own, with a connection of its own.
        create_autocomplete_service(data_directory);
        return;
    }

    if (created.is_error())
        dbgln("Unable to open the History database: {}", created.error());
    else
        dbgln("History database was created by a newer Ladybird version; favicons and history will not be persisted this session");
    m_favicon_store = WebView::FaviconStore::create();
    m_history_store = WebView::HistoryStore::create(*m_favicon_store);
    create_autocomplete_service({});
}

Function<void()> Application::fetch_remote_suggestions(WebView::SearchEngine const& engine, String const& query, WebView::IsPrivate is_private, Function<void(RemoteResponse)> on_response)
{
    return HubConnection::the().fetch_search_suggestions(engine.name, query, is_private,
        [on_response = move(on_response)](Hub::RequestResponse response) {
            auto content_type = HTTP::HeaderList::create(move(response.headers))->get("Content-Type"sv);
            on_response({
                .had_network_error = response.had_network_error,
                .response_code = response.response_code,
                .content_type = move(content_type),
                .body = MUST(ByteBuffer::copy(response.body.bytes())),
            });
        });
}

WebView::FaviconStore& Application::favicon_store(WebView::IsPrivate is_private)
{
    if (is_private == WebView::IsPrivate::No)
        return *s_the->m_favicon_store;
    if (!s_the->m_private_favicon_store)
        s_the->m_private_favicon_store = WebView::FaviconStore::create();
    return *s_the->m_private_favicon_store;
}

// NB: The favicons of history and of bookmarks share a store, so it is only once the bookmarks are read that the
//     ones nothing uses any more are known.
void Application::remove_unreferenced_favicons(HashTable<String> referenced_hashes)
{
    if (!m_should_remove_unreferenced_favicons)
        return;
    m_should_remove_unreferenced_favicons = false;

    for (auto& hash : m_history_store->referenced_favicon_hashes())
        referenced_hashes.set(move(hash));
    m_favicon_store->remove_unreferenced_favicons(referenced_hashes);
}

SessionStore& Application::session_store(WebView::IsPrivate is_private)
{
    if (is_private == WebView::IsPrivate::No)
        return *s_the->m_session_store;

    // NB: Private windows keep nothing for the next run, and the next private session starts with nothing.
    if (!s_the->m_private_session_store)
        s_the->m_private_session_store = SessionStore::create();
    return *s_the->m_private_session_store;
}

bool Application::clear_history_since(UnixDateTime since)
{
    // If we cannot enumerate the URLs or there are too many, ask extensions to refresh the entire list.
    auto removed = m_history_store->try_list_entries({}, 0, WebView::ExtensionPlaces::max_removed_history_urls + 1, { .visited_since = since, .with_favicons = false });
    bool success = m_autocomplete_service->clear_history_since(*m_history_store, since);
    if (success && (removed.is_error() || removed.value().size() > WebView::ExtensionPlaces::max_removed_history_urls)) {
        HubConnection::the().async_history_pages_removed(true, {});
    } else if (success && !removed.value().is_empty()) {
        Vector<String> removed_urls;
        removed_urls.ensure_capacity(removed.value().size());
        for (auto& entry : removed.value())
            removed_urls.unchecked_append(move(entry.url));
        HubConnection::the().async_history_pages_removed(false, removed_urls);
    }
    for (auto* store : { m_session_store.ptr(), m_private_session_store.ptr() }) {
        if (!store)
            continue;
        if (auto result = store->remove_entries_accessed_since(since); result.is_error()) {
            dbgln("Unable to remove closed session entries: {}", result.error());
            success = false;
        }
    }
    on_recently_closed_entries_changed();
    return success;
}

void Application::quit_for_signal()
{
    if (m_quit_is_finishing)
        return;

    // The windows stay open in the session store, for the next launch to recover.
    // NB: QApplication::quit() would ask the windows to close first, which their pages may refuse. A signal does not
    //     wait for them, so this ends the event loop directly.
    m_quit_is_finishing = true;
    session_store(WebView::IsPrivate::No).application_quitting();
    Core::EventLoop::current().quit(0);
}

static WindowConfiguration window_configuration_for(SessionWindowGeometry const& geometry)
{
    QRect rect { geometry.x, geometry.y, geometry.width, geometry.height };

    // The display a window was on may be gone since the last run, so the window comes back on a screen that's there.
    auto* screen = QGuiApplication::screenAt(rect.center());
    if (!screen)
        screen = QGuiApplication::primaryScreen();
    if (screen)
        rect = BrowserWindow::rect_fitted_into(rect, screen->availableGeometry());

    return {
        .x = Web::DevicePixels { rect.x() },
        .y = Web::DevicePixels { rect.y() },
        .width = Web::DevicePixels { rect.width() },
        .height = Web::DevicePixels { rect.height() },
        .maximized = geometry.maximized,
    };
}

BrowserWindow* Application::restore_previous_session(WindowConfiguration const& frontmost_window_configuration)
{
    auto plan = session_store(WebView::IsPrivate::No).take_launch_plan();

    BrowserWindow* frontmost_window = nullptr;
    for (size_t i = 0; i < plan.size(); ++i) {
        auto const& restored = plan[i];
        // The plan lists the frontmost window last, and opening the windows in that order leaves it on top.
        auto configuration = restored.geometry.has_value()
            ? window_configuration_for(*restored.geometry)
            : (i == plan.size() - 1 ? frontmost_window_configuration : configuration_for_new_window());

        auto* window = new BrowserWindow({}, BrowserWindow::IsPopupWindow::No, WebView::IsPrivate::No, {}, restored.window_id);
        present_window(*window, configuration, ShowWindow::Yes, &restored);
        frontmost_window = window;
    }
    return frontmost_window;
}

// After Ladybird quit unexpectedly, a card over the top of the page offers to restore the tabs that were open.
void Application::offer_to_restore_unexpectedly_closed_tabs()
{
    auto& store = session_store(WebView::IsPrivate::No);
    if (store.consecutive_unclean_exits() == 0)
        return;

    Vector<SessionWindowId> unit_ids;
    size_t tab_count = 0;
    for (auto const& unit : store.recently_closed_units(NumericLimits<size_t>::max())) {
        if (!unit.from_startup_recovery)
            continue;
        unit_ids.append(unit.id);
        tab_count += unit.tab_count;
    }
    if (unit_ids.is_empty())
        return;

    // NB: The recovery card belongs to the regular session, if we only have a private window create a regular window
    //     to show it in.
    auto* regular_window = non_private_window_if_any();

    auto& window = regular_window
        ? *regular_window
        : new_window({ settings().new_tab_page_url() }, configuration_for_new_window());

    if (!window.current_tab())
        return;

    auto restore_tabs = [window = QPointer<BrowserWindow>(&window), unit_ids = AK::move(unit_ids)] {
        // A window that still shows only the new tab page it opened with is taken over by the tabs restored first.
        QPointer<Tab> new_tab_page = window ? window->only_new_tab_page() : nullptr;

        // NB: The units are listed most recently closed first, and reopening them oldest first keeps their order.
        for (size_t i = unit_ids.size(); i > 0; --i) {
            auto reopen_closed_window = new_tab_page && i == unit_ids.size() ? ReopenClosedWindow::InTargetWindow : ReopenClosedWindow::InNewWindow;
            Application::the().reopen_recently_closed_tab(window, unit_ids[i - 1], reopen_closed_window);
        }

        if (new_tab_page && window->tab_count() > 1)
            window->close_tab_without_keeping_it(window->tab_index(new_tab_page));
    };
    auto question = tab_count == 1 ? QStringLiteral("Restore the tab you had open?") : qformatted("Restore the {} tabs you had open?", tab_count);
    Vector<PageCard::Button> buttons;
    buttons.append({ "Not now", PageCard::ButtonRole::Secondary, {} });
    buttons.append({ "Restore tabs", PageCard::ButtonRole::Primary, AK::move(restore_tabs) });
    window.show_page_card(BrowserWindow::PageCardSlot::RestoreSession, BROWSER_NAME " quit unexpectedly", question, AK::move(buttons));
}

void Application::open_startup_tabs(BrowserWindow& window, Vector<URL::URL> const& urls)
{
    auto const& new_tab_page_url = Application::settings().new_tab_page_url();
    for (size_t i = 0; i < urls.size(); ++i) {
        auto& tab = window.new_tab_from_url(urls[i], i == 0 ? Web::HTML::ActivateTab::Yes : Web::HTML::ActivateTab::No, BrowserWindow::TabLocation::end());
        if (urls.size() == 1 && urls[i] == new_tab_page_url) {
            tab.set_url_is_hidden(true);
            QTimer::singleShot(0, &window, [tab = QPointer<Tab>(&tab)] {
                if (tab)
                    tab->focus_location_editor();
            });
        }
    }
}

BrowserWindow* Application::non_private_window_if_any() const
{
    if (m_active_window && m_active_window->is_private() == WebView::IsPrivate::No)
        return m_active_window;

    for (auto* widget : QApplication::topLevelWidgets()) {
        if (auto* window = as_if<BrowserWindow>(widget); window && window->is_private() == WebView::IsPrivate::No)
            return window;
    }

    return nullptr;
}

WindowConfiguration Application::configuration_for_new_window() const
{
    if (auto* previous_active_window = active_window_if_any(); previous_active_window && previous_active_window->isVisible()) {
        return {
            .x = previous_active_window->pos().x() + new_window_cascade_offset,
            .y = previous_active_window->pos().y() + new_window_cascade_offset,
            .width = previous_active_window->width(),
            .height = previous_active_window->height(),
            .maximized = previous_active_window->isMaximized(),
        };
    }

    auto const& window_settings = Application::settings().window_settings();
    WindowConfiguration configuration {
        .width = window_settings.size.width(),
        .height = window_settings.size.height(),
        .maximized = window_settings.maximized,
    };
    if (window_settings.position.has_value()) {
        configuration.x = window_settings.position->x();
        configuration.y = window_settings.position->y();
    }
    return configuration;
}

void Application::open_new_tab()
{
    if (!m_active_window) {
        open_new_window(WebView::IsPrivate::No);
        return;
    }

    m_active_window->open_new_tab();
}

BrowserWindow& Application::open_new_window(WebView::IsPrivate is_private)
{
    // FIXME: Create a new tab page specific to private windows.
    return new_window({}, configuration_for_new_window(), BrowserWindow::IsPopupWindow::No, is_private, {}, ShowWindow::Yes, {}, [](BrowserWindow& window) {
        window.open_new_tab();
    });
}

void Application::restart_private_browsing_session()
{
    if (m_private_session_restart_in_progress || m_quit_in_progress)
        return;

    m_private_session_restart_in_progress = true;
    ask_next_window_to_close_for_private_session_restart();
}

void Application::ask_next_window_to_close_for_private_session_restart()
{
    if (!m_private_session_restart_in_progress)
        return;

    for (auto* widget : QApplication::topLevelWidgets()) {
        auto* window = as_if<BrowserWindow>(widget);
        if (!window || window->is_private() == WebView::IsPrivate::No || window->has_agreed_to_close())
            continue;

        window->request_close_preflight([this](bool approved) {
            if (!approved) {
                cancel_private_session_restart();
                return;
            }
            QTimer::singleShot(0, m_application.ptr(), [this]() {
                ask_next_window_to_close_for_private_session_restart();
            });
        });

        return;
    }

    // Finish outside a page's reply, after checking again for windows opened during the preflight.
    QTimer::singleShot(0, m_application.ptr(), [this]() {
        finish_private_session_restart();
    });
}

void Application::finish_private_session_restart()
{
    if (!m_private_session_restart_in_progress)
        return;

    Vector<QPointer<BrowserWindow>> windows;
    for (auto* widget : QApplication::topLevelWidgets()) {
        auto* window = as_if<BrowserWindow>(widget);
        if (!window || window->is_private() == WebView::IsPrivate::No)
            continue;

        if (!window->has_agreed_to_close()) {
            ask_next_window_to_close_for_private_session_restart();
            return;
        }

        windows.append(window);
    }

    HubConnection::the().async_reset_private_browsing_session();

    // Views pending deferred deletion may still report their history, and the replacement store reuses their ids.
    RemoteView::for_each([](RemoteView& view) {
        if (view.is_private() == WebView::IsPrivate::Yes)
            view.clear_session_tab_id();
    });
    m_private_session_store = nullptr;
    m_private_favicon_store = nullptr;
    // The Hub forgets the private overrides as it resets the session, but tells this process only later.
    settings().forget_private_host_settings();
    open_new_window(WebView::IsPrivate::Yes);

    for (auto const& window : windows) {
        if (window)
            window->close_after_checks();
    }

    m_private_session_restart_in_progress = false;
}

void Application::cancel_private_session_restart()
{
    if (!m_private_session_restart_in_progress)
        return;

    for (auto* widget : QApplication::topLevelWidgets()) {
        if (auto* window = as_if<BrowserWindow>(widget); window && window->is_private() == WebView::IsPrivate::Yes && !window->is_closing_individually())
            window->cancel_window_close_preflight();
    }

    m_private_session_restart_in_progress = false;
}

void Application::focus_location_editor()
{
    if (!m_active_window) {
        open_new_window(WebView::IsPrivate::No);
        return;
    }

    if (auto* tab = m_active_window->current_tab())
        tab->focus_location_editor();
}

static BrowserWindow* source_window_for_closed_tab(Optional<SessionWindowId> source_window_id, WebView::IsPrivate is_private)
{
    if (!source_window_id.has_value())
        return nullptr;
    for (auto* widget : QApplication::topLevelWidgets()) {
        auto* window = as_if<BrowserWindow>(widget);
        if (window && window->is_private() == is_private && window->session_window_id() == source_window_id)
            return window;
    }
    return nullptr;
}

Optional<Application::RestoredSession> Application::reopen_closed_session_for_extension(RecentlyClosedSessionUnit const& closed)
{
    // A window always reopens on its own. A tab prefers its old window if it's still open.
    BrowserWindow* window = nullptr;
    if (!closed.was_window) {
        window = source_window_for_closed_tab(closed.source_window_id, WebView::IsPrivate::No);
        if (!window)
            window = non_private_window_if_any();
        if (window && !window->isVisible())
            return {};
    }

    OwnPtr<BrowserWindow> pending;
    if (!window) {
        pending = make<BrowserWindow>(Vector<URL::URL> {});
        window = pending.ptr();
    }

    auto restored = window->restore_closed_session_for_extension(closed, [&](auto const& geometry) {
        if (pending) {
            auto configuration = geometry.has_value() ? window_configuration_for(*geometry) : configuration_for_new_window();
            present_window(*pending.leak_ptr(), configuration, ShowWindow::Yes);
        }
    });
    if (!restored.has_value()) {
        if (pending && window->session_window_id().has_value())
            window->session().window_detached(*window->session_window_id());
        return {};
    }
    if (closed.was_window)
        return RestoredSession { .window_key = window->hub_window_key() };
    return RestoredSession { .tab_id = *restored };
}

Tab* Application::reopen_recently_closed_tab(BrowserWindow* target_window, Optional<SessionWindowId> unit_id, ReopenClosedWindow reopen_closed_window)
{
    auto is_private = target_window ? target_window->is_private() : WebView::IsPrivate::No;
    auto& session = target_window ? target_window->session() : session_store(WebView::IsPrivate::No);
    auto closed_unit = unit_id.has_value() ? session.take_closed_unit(*unit_id) : session.take_most_recently_closed();
    if (closed_unit.is_error()) {
        dbgln("Unable to reopen the most recently closed session unit: {}", closed_unit.error());
        return nullptr;
    }
    if (!closed_unit.value().has_value())
        return nullptr;

    auto unit = closed_unit.value().release_value();

    auto* source = unit.was_window ? nullptr : source_window_for_closed_tab(unit.source_window_id, is_private);
    auto* window = source ? source : target_window;
    bool restoring_to_source_window = source != nullptr;
    if ((unit.was_window && reopen_closed_window == ReopenClosedWindow::InNewWindow) || !window) {
        auto configuration = unit.geometry.has_value() ? window_configuration_for(*unit.geometry) : configuration_for_new_window();
        window = &new_window({}, configuration, BrowserWindow::IsPopupWindow::No, is_private);
        if (unit.extension_values)
            window->restore_extension_values(*unit.extension_values);
    }

    Optional<int> next_insertion_index;
    if (restoring_to_source_window && unit.source_tab_index.has_value())
        next_insertion_index = static_cast<int>(clamp(*unit.source_tab_index, 0, static_cast<i64>(window->tab_count())));

    QPointer<Tab> tab_to_activate;
    i64 restored_tab_index = 0;
    for (auto& closed_tab : unit.tabs) {
        auto location = next_insertion_index.has_value() ? BrowserWindow::TabLocation::at_index(*next_insertion_index) : BrowserWindow::TabLocation::end();
        Optional<SessionStore::ReopenedTab> reopened;
        if (closed_tab.tab_id.has_value())
            reopened = SessionStore::ReopenedTab { .unit_id = unit.id, .tab_id = *closed_tab.tab_id, .active_url = closed_tab.active_url, .current_used_step_index = closed_tab.current_used_step_index };
        auto batch = window->batch_reports_to_hub();
        auto& tab = window->create_new_tab(Web::HTML::ActivateTab::No, location, { .extension_values = move(closed_tab.extension_values) }, move(reopened));
        window->tab_widget().prepare_hidden_tab_for(tab, closed_tab.active_url);
        if (next_insertion_index.has_value())
            ++*next_insertion_index;

        if (restored_tab_index == unit.active_tab_index)
            tab_to_activate = &tab;

        if (!closed_tab.history.has_value() || tab.view().restore_session_history_from_snapshot(closed_tab.history.release_value()).is_error())
            tab.navigate(closed_tab.active_url);

        if (closed_tab.pinned) {
            // Back in its own window, a pinned tab goes back to its place in the pinned group.
            Optional<int> pinned_index;
            if (restoring_to_source_window && unit.source_tab_index.has_value())
                pinned_index = static_cast<int>(*unit.source_tab_index);
            window->pin_tab(tab, pinned_index);
        }
        ++restored_tab_index;
    }

    // Pinning a reopened tab can move it, so its index is resolved only now.
    if (tab_to_activate) {
        if (auto index = window->tab_index(tab_to_activate); index >= 0)
            window->activate_tab(index);
    }

    update_reopen_recently_closed_actions();
    if (auto* hub = HubConnection::the_if_connected(); hub && is_private == WebView::IsPrivate::No)
        hub->async_closed_sessions_changed();
    return tab_to_activate;
}

void Application::crash_reports_changed()
{
    update_feedback_buttons();
    update_review_crash_reports_action();
}

void Application::update_feedback_buttons()
{
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (auto* window = as_if<BrowserWindow>(widget))
            window->toolbar().update_feedback_button();
    }
}

void Application::remember_open_file(QString const& path, WebView::IsPrivate is_private)
{
    if (!QDir::isAbsolutePath(path))
        return;
    settings().set_last_open_directory(ak_byte_string_from_qstring(QFileInfo(path).absolutePath()), is_private);
}

void Application::show_open_file_picker(QWidget* parent, QString const& title, QString const& name_filter, WebView::IsPrivate is_private, Function<void(QUrl const&)> on_chosen)
{
    // NB: A page can close its tab or window, and so destroy the parent, while the user is choosing. The picker must
    //     not run an event loop of its own then, as a platform's native picker is destroyed inside that loop.
    auto directory = qstring_from_ak_string(settings().last_open_directory(is_private));
    auto* dialog = new FileDialog(parent, title, directory, name_filter);
    dialog->setFileMode(QFileDialog::ExistingFile);

    QObject::connect(dialog, &QDialog::finished, dialog, [dialog, is_private, on_chosen = move(on_chosen)](int result) {
        auto urls = dialog->selectedUrls();
        if (result != QDialog::Accepted || urls.isEmpty())
            return;
        remember_open_file(urls.first().toLocalFile(), is_private);
        on_chosen(urls.first());
    });

    dialog->open();
}

void Application::choose_file_to_open(QWidget* parent, WebView::IsPrivate is_private, Function<void(URL::URL)> on_chosen)
{
    show_open_file_picker(parent, "Open file", "All Files (*.*)", is_private, [on_chosen = move(on_chosen)](QUrl const& file) {
        if (auto url = ak_url_from_qurl(file); url.has_value())
            on_chosen(url.release_value());
    });
}

void Application::open_file()
{
    if (!m_active_window) {
        choose_file_to_open(nullptr, WebView::IsPrivate::No, [this](URL::URL url) {
            new_window({ move(url) });
        });
        return;
    }

    m_active_window->open_file();
}

// The windows that a quit asks and closes. The browser window that the user looked at last is asked first.
static Vector<HubWindow*> windows_to_quit(BrowserWindow* active_window)
{
    Vector<HubWindow*> windows;
    for (auto* window : visible_browser_windows_active_first(active_window))
        windows.append(window);
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (auto* window = as_if<ExtensionWindow>(widget); window && window->isVisible())
            windows.append(window);
    }
    return windows;
}

void Application::quit()
{
    // A quit is already asking the pages, so a repeated one does nothing.
    if (m_quit_in_progress || m_download_prompt)
        return;

    if (m_private_session_restart_in_progress)
        cancel_private_session_restart();

    m_quit_in_progress = true;
    m_windows_awaiting_quit_preflight.clear();

    for (auto* window : windows_to_quit(m_active_window))
        m_windows_awaiting_quit_preflight.append(&window->widget());
    ask_next_window_to_close_for_quit();
}

void Application::ask_next_window_to_close_for_quit()
{
    while (!m_windows_awaiting_quit_preflight.is_empty()) {
        auto widget = m_windows_awaiting_quit_preflight.take_first();
        if (!widget)
            continue;

        as<HubWindow>(*widget).request_close_preflight([this](bool approved) {
            if (approved)
                ask_next_window_to_close_for_quit();
            else
                cancel_quit();
        });
        return;
    }

    // The quit finishes on a later turn of the event loop, so that it never terminates the application from inside a
    // page's reply, or from inside the system's own request to quit.
    QTimer::singleShot(0, m_application.ptr(), [this] {
        finish_quit();
    });
}

bool Application::ask_windows_yet_to_agree_to_quit(bool recheck_documents)
{
    for (auto* window : windows_to_quit(m_active_window)) {
        if (!window->has_agreed_to_close() || (recheck_documents && !window->is_window_close_approved()))
            m_windows_awaiting_quit_preflight.append(&window->widget());
    }
    if (m_windows_awaiting_quit_preflight.is_empty())
        return false;

    ask_next_window_to_close_for_quit();
    return true;
}

void Application::finish_quit()
{
    // A window can open while the quit asks the others, so any window that hasn't agreed yet gets asked before anything
    // closes.
    if (ask_windows_yet_to_agree_to_quit())
        return;

    // Downloads are stopped only once every page has agreed, so a page that keeps the windows open leaves them running.
    // The user is not asked again once the update installer has started.
    if (!m_stop_downloads_for_quit) {
        auto asks_about_downloads = RemoteDownloads::the().has_unresumable_downloads();
        m_stop_downloads_for_quit = prepare_to_stop_active_downloads();
        if (!m_stop_downloads_for_quit) {
            cancel_quit();
            return;
        }
        // The downloads prompt runs an event loop of its own, in which windows can open and pages can change.
        if (asks_about_downloads && ask_windows_yet_to_agree_to_quit(true))
            return;
    }

    // The windows stay open until the installer is ready. It can still fail, or the user can decline its UAC prompt.
    if (m_restart == Restart::ByInstaller && !m_restart_command.installer.has_value()) {
        start_update_installer();
        return;
    }

    // The installer gives up if the windows take too long to agree, and nothing would open Ladybird again.
    if (m_restart_command.installer.has_value() && m_restart_command.installer->has_ended()) {
        cancel_update_installation("The installer ended before the windows closed"sv);
        return;
    }

    m_stop_downloads_for_quit();

    // The session store hears of the quit only once every window has agreed, so a canceled quit never reaches it. In
    // quitting mode, it keeps each window that closes as an open one, for the next launch to recover.
    m_quit_is_finishing = true;
    session_store(WebView::IsPrivate::No).application_quitting();

    // Each window's pages agreed, so it closes at once; the active window goes last, so no close activates another.
    auto windows = windows_to_quit(m_active_window);
    for (auto* window : windows.in_reverse())
        window->close_after_checks();

    QApplication::quit();
}

void Application::cancel_quit()
{
    m_quit_in_progress = false;
    m_stop_downloads_for_quit = {};
    // Once Sparkle has installed an update, it relaunches Ladybird whenever Ladybird next quits. A canceled quit calls
    // off every other restart. A running installer times out by itself if Ladybird stays open.
    auto was_starting_update_installer = m_restart == Restart::ByInstaller;
    if (m_restart != Restart::ByUpdater)
        m_restart = Restart::None;
    m_restart_command.installer.clear();
    if (was_starting_update_installer)
        update_update_buttons();
    m_windows_awaiting_quit_preflight.clear();

    // The windows whose pages already agreed go back to needing their own close check.
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (auto* window = as_if<HubWindow>(widget); window && !window->is_closing_individually())
            window->cancel_window_close_preflight();
    }

    // No activation was reported during the quit, and the window the quit left active gets no new WindowActivate while
    // it stays active, so it's reported here as the most recent window.
    if (m_active_window && m_active_window->isActiveWindow())
        m_active_window->report_activation_to_session_store();
}

Function<void()> Application::prepare_to_stop_active_downloads(HubWindow* window)
{
    if (m_download_prompt)
        return {};
    auto cancel_unresumable = RemoteDownloads::the().has_unresumable_downloads();
    if (cancel_unresumable) {
        DownloadPrompt prompt;
        auto* parent = window ? &window->widget() : active_window_if_any();
        QPointer<QMessageBox> dialog = new QMessageBox(parent);
        if (parent)
            close_dialog_with_parent(*dialog);
        dialog->setStyleSheet(ChromeStyle::panel_button_style_sheet("QPushButton", ":default"));
        dialog->setWindowTitle(BROWSER_NAME);
        dialog->setIcon(QMessageBox::Warning);
        dialog->setText("Downloads are still in progress.");
        dialog->setInformativeText("Quitting will cancel downloads that cannot be resumed.");
        auto* quit_button = dialog->addButton("Quit and Cancel Downloads", QMessageBox::DestructiveRole);
        dialog->addButton(QMessageBox::Cancel);
        dialog->setDefaultButton(QMessageBox::Cancel);
        {
            TemporaryChange deciding { m_download_prompt, &prompt };
            dialog->exec();
        }

        // The dialog has lost its parent if the window went away in the meantime.
        auto wants_to_quit = dialog && dialog->parentWidget() == parent && dialog->clickedButton() == quit_button;
        delete dialog;
        if (!wants_to_quit) {
            if (prompt.on_cancel)
                prompt.on_cancel();
            return {};
        }
    }

    return [cancel_unresumable] {
        auto& downloader = RemoteDownloads::the();
        if (cancel_unresumable)
            downloader.cancel_unresumable_downloads();
        downloader.pause_active_downloads();
    };
}

void Application::open_picture_in_picture_window(u64 view_id, u64 owner_view_id, Gfx::IntSize video_size)
{
    auto* owner_view = RemoteView::find(owner_view_id);
    if (!owner_view) {
        // NB: The owner went away before this arrived. The Hub must still hear that the window closed, or it would keep
        //     the window and its view.
        if (auto* hub = HubConnection::the_if_connected())
            hub->async_pip_did_close(view_id, false);
        return;
    }
    auto window = Ladybird::create_picture_in_picture_window(*owner_view, view_id, video_size);
    window->on_resize = [view_id](Gfx::IntSize size) {
        if (auto* hub = HubConnection::the_if_connected())
            hub->async_pip_did_resize(view_id, size);
    };
    window->on_close = [view_id](auto video_keeps_playing) {
        if (auto* hub = HubConnection::the_if_connected())
            hub->async_pip_did_close(view_id, video_keeps_playing == WebView::PictureInPictureWindow::VideoKeepsPlaying::Yes);
    };
    m_picture_in_picture_windows.set(view_id, move(window));
}

void Application::hide_picture_in_picture_window(u64 view_id)
{
    if (auto* window = m_picture_in_picture_windows.get(view_id).value_or(nullptr))
        window->hide();
}

void Application::set_picture_in_picture_video_size(u64 view_id, Gfx::IntSize video_size)
{
    if (auto* window = m_picture_in_picture_windows.get(view_id).value_or(nullptr))
        window->set_video_size(video_size);
}

void Application::close_picture_in_picture_window(u64 view_id)
{
    // NB: A window holds the view, which lets the Hub's view go as it goes. With no window, nothing here ever held it.
    if (m_picture_in_picture_windows.remove(view_id))
        return;
    if (auto* hub = HubConnection::the_if_connected())
        hub->async_destroy_view(view_id);
}

// The window that shows this view in one of its tabs, if any.
static BrowserWindow* window_for_view(RemoteView const& view)
{
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (auto* window = as_if<BrowserWindow>(widget); window && window->tab_for_view(view))
            return window;
    }
    return nullptr;
}

// The window that reported to the Hub with the key.
HubWindow* Application::window_with_hub_key(u64 key)
{
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (auto* window = as_if<HubWindow>(widget); window && window->hub_window_key() == key)
            return window;
    }
    return nullptr;
}

static ExtensionWindow* extension_window_with_view(u64 view_id)
{
    auto* view = RemoteView::find(view_id);
    return view ? ExtensionWindow::find(*view) : nullptr;
}

// The tab that shows the view, with its window, if a window has it.
static Tab* tab_with_view(u64 view_id, BrowserWindow*& window)
{
    auto* view = RemoteView::find(view_id);
    window = view ? window_for_view(*view) : nullptr;
    return window ? window->tab_for_view(*view) : nullptr;
}

static Optional<String> move_between_windows_error(BrowserWindow const& window, WebView::IsPrivate target_is_private)
{
    // Moving the last tab would have to close the window whose prompt is still open.
    if (window.is_deciding_on_downloads())
        return "The window is closing"_string;
    // NB: The Hub asks for no move between a private and a non-private window. Refuse one anyway, as a drag does.
    if (window.is_private() == target_is_private)
        return {};
    if (target_is_private == WebView::IsPrivate::Yes)
        return "Cannot move non-private tabs to private window"_string;
    return "Cannot move private tabs to non-private window"_string;
}

static Optional<String> move_tabs_for_extension(Vector<WebView::TabMove> const& moves)
{
    // NB: Every tab and window is checked before any tab moves, as other browsers do, so that a call that fails moves
    //     nothing.
    for (auto const& tab_move : moves) {
        BrowserWindow* window = nullptr;
        if (extension_window_with_view(tab_move.view_id) || is<ExtensionWindow>(Application::window_with_hub_key(tab_move.window_key)))
            return "Tabs can only be moved to and from normal windows"_string;
        auto* target = as_if<BrowserWindow>(Application::window_with_hub_key(tab_move.window_key));
        if (!tab_with_view(tab_move.view_id, window) || !target)
            return "The tab or the window is gone"_string;
        if (target != window) {
            if (auto error = move_between_windows_error(*window, target->is_private()); error.has_value())
                return error;
        }
    }
    for (auto const& tab_move : moves) {
        BrowserWindow* window = nullptr;
        auto* tab = tab_with_view(tab_move.view_id, window);
        auto* target = as_if<BrowserWindow>(Application::window_with_hub_key(tab_move.window_key));
        if (!tab || !target)
            continue;
        auto index = static_cast<int>(min(tab_move.index, static_cast<u32>(NumericLimits<int>::max())));
        // NB: The index is where the tab ends up, as other browsers place it. A tab that moves to another window does
        //     not become its active tab, as in other browsers.
        if (target == window)
            window->move_tab(window->tab_index(tab), index);
        else
            window->move_tab_to_window(window->tab_index(tab), *target, index, Web::HTML::ActivateTab::No);
    }
    return {};
}

// NB: The bounds are those of the frame, as the window reports them, and the geometry is that of the inside. A bound that
//     the request does not give stays as it is.
static void set_window_frame(QWidget& window, WebView::WindowRequest const& request)
{
    auto frame = window.frameGeometry();
    auto inside = window.geometry();
    auto left = request.left.value_or(frame.x()) + (inside.x() - frame.x());
    auto top = request.top.value_or(frame.y()) + (inside.y() - frame.y());
    auto width = request.width.value_or(frame.width()) - (frame.width() - inside.width());
    auto height = request.height.value_or(frame.height()) - (frame.height() - inside.height());
    window.setGeometry(left, top, max(width, 1), max(height, 1));
}

static void set_window_state(QWidget& window, WebView::WindowState state)
{
    // NB: A page in full screen leaves it first, as that gives the window back the state it had before the page.
    if (auto* browser_window = as_if<BrowserWindow>(window); browser_window && browser_window->fullscreen_mode().is_api_fullscreen())
        browser_window->fullscreen_mode().exit(FullscreenMode::ExitInitiatedBy::UI);
    switch (state) {
    case WebView::WindowState::Normal:
        window.showNormal();
        return;
    case WebView::WindowState::Minimized:
        window.showMinimized();
        return;
    case WebView::WindowState::Maximized:
        window.showMaximized();
        return;
    case WebView::WindowState::Fullscreen:
        window.showFullScreen();
        return;
    }
}

static Optional<Web::DevicePixels> device_pixels(Optional<i32> value)
{
    return value.has_value() ? Optional<Web::DevicePixels> { *value } : Optional<Web::DevicePixels> {};
}

void Application::do_window_request(WebView::WindowRequest const& request, Function<void(Optional<String> error, Optional<u64> window_key)> on_done)
{
    using Kind = WebView::WindowRequest::Kind;

    if (request.kind == Kind::RemoveTab) {
        // The Hub has checked beforeunload. Confirm the same documents are still
        // there once the user has decided whether to stop any downloads.
        auto view_id = request.view_id.value_or(0);
        bool closed = false;
        if (auto* popup = extension_window_with_view(view_id)) {
            closed = popup->close_for_extension();
        } else {
            BrowserWindow* window = nullptr;
            if (auto* tab = tab_with_view(view_id, window); tab && !tab->has_pending_close_request())
                closed = window->close_tab_for_extension(window->tab_index(tab));
        }
        on_done(closed ? Optional<String> {} : "The tab was not closed"_string, {});
        return;
    }

    if (request.view_id.has_value() && extension_window_with_view(*request.view_id)) {
        // The window always shows its only tab.
        if (request.kind == Kind::ActivateTab)
            on_done({}, {});
        else if (request.kind == Kind::SetTabPinned)
            on_done("The tab of a popup window cannot be pinned"_string, {});
        else
            on_done("Tabs can only be moved to and from normal windows"_string, {});
        return;
    }

    BrowserWindow* window = nullptr;
    auto* tab = request.view_id.has_value() ? tab_with_view(*request.view_id, window) : nullptr;
    if (request.view_id.has_value() && !tab) {
        on_done("The tab is gone"_string, {});
        return;
    }
    if (request.kind == Kind::MoveTabs) {
        on_done(move_tabs_for_extension(request.moves), {});
        return;
    }
    if (request.kind == Kind::ActivateTab || request.kind == Kind::SetTabPinned) {
        if (request.kind == Kind::ActivateTab)
            window->activate_tab(window->tab_index(tab));
        else if (request.pinned)
            window->pin_tab(*tab);
        else
            window->unpin_tab(*tab);
        auto pin_was_refused = request.kind == Kind::SetTabPinned && request.pinned && !tab->is_pinned();
        on_done(pin_was_refused ? "Cannot pin a tab while it is closing"_string : Optional<String> {}, {});
        return;
    }

    if (request.kind == Kind::OpenWindow) {
        // NB: What the request does not give is as for a window that the user opens.
        auto configuration = configuration_for_new_window();
        configuration.allow_scripts_to_close_initial_tabs = request.allow_scripts_to_close;
        auto has_bounds = request.left.has_value() || request.top.has_value() || request.width.has_value() || request.height.has_value();
        if (has_bounds || request.state.has_value()) {
            configuration.x = device_pixels(request.left).value_or(configuration.x.value_or(0));
            configuration.y = device_pixels(request.top).value_or(configuration.y.value_or(0));
            configuration.width = device_pixels(request.width).value_or(configuration.width.value_or(0));
            configuration.height = device_pixels(request.height).value_or(configuration.height.value_or(0));
            configuration.maximized = false;
        }
        auto is_popup = request.is_popup ? BrowserWindow::IsPopupWindow::Yes : BrowserWindow::IsPopupWindow::No;
        auto arrange = [&](HubWindow& new_window) {
            if (request.title_preface.has_value())
                new_window.set_title_preface(*request.title_preface);
            if (has_bounds)
                set_window_frame(new_window.widget(), request);
            if (request.state.has_value())
                set_window_state(new_window.widget(), *request.state);
        };

        // A page of an extension has controls of its own, while the user needs the address of a website. The new tab page
        // does not count, as the user may have set it to a page of another extension.
        if (request.is_popup && !request.is_private && !tab && request.urls.size() == 1 && URL::is_extension_scheme(request.urls.first().scheme())) {
            auto& new_window = open_extension_window(request.urls.first(), request.extension_name, configuration);
            arrange(new_window);
            new_window.start_reporting_to_hub();
            on_done({}, new_window.hub_window_key());
            return;
        }

        auto is_private = request.is_private ? WebView::IsPrivate::Yes : WebView::IsPrivate::No;
        if (tab) {
            if (auto error = move_between_windows_error(*window, is_private); error.has_value()) {
                on_done(move(error), {});
                return;
            }
        }
        auto& new_window = this->new_window(tab ? Vector<URL::URL> {} : request.urls, configuration, is_popup, is_private, {}, ShowWindow::Yes, {}, [&](BrowserWindow& new_window) {
            if (tab)
                window->move_tab_to_window(window->tab_index(tab), new_window, 0);
            else if (request.urls.is_empty())
                new_window.open_new_tab(BrowserWindow::TabLocation::end(), request.allow_scripts_to_close);
            arrange(new_window);
        });

        on_done({}, new_window.hub_window_key());
        return;
    }

    auto* target = window_with_hub_key(request.window_key);
    if (!target) {
        on_done("The window is gone"_string, {});
        return;
    }
    auto& widget = target->widget();
    if (request.kind == Kind::ChangeWindow) {
        if (request.title_preface.has_value())
            target->set_title_preface(*request.title_preface);
        if (request.state.has_value())
            set_window_state(widget, *request.state);
        // NB: A bound that the request does not give stays as it is. The Hub takes bounds only with the normal state.
        if (request.left.has_value() || request.top.has_value() || request.width.has_value() || request.height.has_value()) {
            if (!request.state.has_value() && (widget.isMaximized() || widget.isFullScreen() || widget.isMinimized()))
                widget.showNormal();
            set_window_frame(widget, request);
        }
        if (request.focused == true)
            target->bring_to_front();
        if (request.draw_attention)
            QApplication::alert(&widget);
        on_done({}, {});
        return;
    }
    // NB: The window closes as when the user closes it, once its pages may close.
    target->request_window_close([on_done = move(on_done)](bool closed) {
        on_done(closed ? Optional<String> {} : "The window was not closed"_string, {});
    });
}

OwnPtr<WebView::MediaSessionPlatformBackend> Application::create_media_session_platform_backend()
{
    OwnPtr<WebView::MediaSessionPlatformBackend> backend;
#if defined(AK_OS_MACOS)
    backend = make<WebView::MediaSessionPlatformBackendMacOS>();
#elif defined(AK_OS_WINDOWS)
    auto windows_backend = WebView::MediaSessionPlatformBackendWindows::create();
    if (windows_backend.is_error()) {
        warnln("Unable to publish media sessions to the system media controls: {}", windows_backend.error());
        return {};
    }
    backend = windows_backend.release_value();
#endif
    if (!backend)
        return {};
    backend->on_action = [](Web::Bindings::MediaSessionAction action, Optional<double> seek_offset, Optional<double> seek_time, Optional<bool> fast_seek) {
        if (auto* hub = HubConnection::the_if_connected())
            hub->async_media_session_action(action, seek_offset, seek_time, fast_seek);
    };
    return backend;
}

WebView::MediaSessionPlatformBackend* Application::media_session_platform_backend()
{
    if (browser_options().headless_mode.has_value())
        return nullptr;
    if (!m_media_session_platform_backend && !m_media_session_platform_backend_is_unavailable) {
        m_media_session_platform_backend = create_media_session_platform_backend();
        m_media_session_platform_backend_is_unavailable = !m_media_session_platform_backend;
    }
    return m_media_session_platform_backend.ptr();
}

OwnPtr<WebView::NotificationBackend> Application::create_notification_backend()
{
#if defined(AK_OS_MACOS)
    return make<WebView::NotificationBackendMacOS>();
#elif defined(AK_OS_LINUX) || defined(AK_OS_FREEBSD)
    return make<WebView::NotificationBackendFreedesktop>();
#else
    return {};
#endif
}

void Application::focus_view_from_notification(u64 view_id)
{
    auto* view = RemoteView::find(view_id);
    if (!view)
        return;
    if (view->on_activate_tab_and_window)
        view->on_activate_tab_and_window();
}

void Application::open_url_in_new_tab_from_notification(URL::URL const& url, Optional<u64> view_id, WebView::IsPrivate is_private)
{
    BrowserWindow* window = nullptr;
    if (view_id.has_value()) {
        if (auto* view = RemoteView::find(*view_id))
            window = window_for_view(*view);
    }
    // The site opens in the notification's own session: a private window's notification never lands in a normal
    // window, nor a normal one in a private window.
    if (window && window->is_private() != is_private)
        window = nullptr;
    if (!window && m_active_window && m_active_window->is_private() == is_private)
        window = m_active_window;
    if (!window) {
        for (auto* widget : QApplication::topLevelWidgets()) {
            if (auto* candidate = qobject_cast<BrowserWindow*>(widget); candidate && candidate->is_private() == is_private) {
                window = candidate;
                break;
            }
        }
    }
    if (!window) {
        new_window({ url }, configuration_for_new_window(), BrowserWindow::IsPopupWindow::No, is_private);
        return;
    }
    window->new_tab_from_url(url, Web::HTML::ActivateTab::Yes, BrowserWindow::TabLocation::end());
    window->bring_to_front();
}

Vector<WebView::BookmarkItem::Bookmark> Application::bookmarks_for_all_tabs_in_active_window() const
{
    auto* window = m_active_window;
    if (!window)
        return {};

    // Every tab gets a bookmark, so this walks the tabs directly: for_each_tab() skips the ones that haven't loaded.
    Vector<WebView::BookmarkItem::Bookmark> bookmarks;
    for (int i = 0; i < window->tab_count(); ++i) {
        auto& tab = *window->tab_at(i);
        if (tab.is_loaded()) {
            auto const& view = tab.view();
            bookmarks.append(WebView::BookmarkItem::Bookmark {
                .url = view.url(),
                .title = view.title().is_empty() ? Optional<String> {} : view.title().to_utf8(),
                .favicon_hash = view.favicon_hash(),
                .favicon_is_site_fallback = view.favicon_is_root(),
            });
            continue;
        }

        // A tab that hasn't loaded shows the title browsing history has for its page, or else its URL, which isn't a
        // title worth keeping.
        auto url = tab.url();
        auto title = tab.title();
        auto has_title = !title.isEmpty() && title != qstring_from_ak_string(url.serialize());
        bookmarks.append(WebView::BookmarkItem::Bookmark {
            .url = url,
            .title = has_title ? ak_string_from_qstring(title) : Optional<String> {},
            .favicon_hash = {},
        });
    }
    return bookmarks;
}

Tab* Application::activate_tab_with_url(URL::URL const& url, URL::ExcludeFragment exclude_fragment) const
{
    auto is_private = m_active_window ? m_active_window->is_private() : WebView::IsPrivate::No;
    for (auto* window : visible_browser_windows_active_first(m_active_window)) {
        if (window->is_private() != is_private)
            continue;

        auto* tab = window->activate_tab_with_url(url, exclude_fragment);
        if (!tab)
            continue;

        if (window->isMinimized())
            window->setWindowState(window->windowState() & ~Qt::WindowMinimized);
        window->raise();
        window->activateWindow();
        return tab;
    }
    return nullptr;
}

void Application::activate_or_open_tab_with_url(URL::URL const& url)
{
    if (auto* tab = activate_tab_with_url(url, URL::ExcludeFragment::Yes)) {
        tab->navigate(url);
        return;
    }

    if (auto* tab = active_tab(); tab && settings().is_builtin_new_tab_page(tab->url())) {
        tab->navigate(url);
        tab->view().setFocus();
        return;
    }

    open_url_in_new_tab(url, Web::HTML::ActivateTab::Yes, {}, m_active_window ? m_active_window->is_private() : WebView::IsPrivate::No);
}

BrowserWindow* Application::window_of_view(u64 view_id) const
{
    auto* view = RemoteView::find(view_id);
    if (!view)
        return nullptr;
    for (auto* window : visible_browser_windows_active_first(m_active_window)) {
        if (window->tab_for_view(*view))
            return window;
    }
    return nullptr;
}

// NB: The window that is active now may not be the one the Hub saw. The new tab belongs with the page that opened it,
//     and if that window is gone, in a window of the same privacy: a view keeps the cookies and history it was made
//     with, whatever the window shows, and a URL from a private page must not end up in a normal session.
Application::NewTabTarget Application::target_for_new_tab(Optional<u64> source_view_id, WebView::IsPrivate is_private) const
{
    auto* source = source_view_id.has_value() ? RemoteView::find(*source_view_id) : nullptr;
    BrowserWindow* fallback = nullptr;
    for (auto* window : visible_browser_windows_active_first(m_active_window)) {
        if (window->is_private() != is_private)
            continue;
        if (!fallback)
            fallback = window;
        if (source) {
            if (auto* opener = window->tab_for_view(*source))
                return { window, opener };
        }
    }
    return { fallback, fallback ? fallback->current_tab() : nullptr };
}

void Application::open_view_in_new_tab(u64 view_id, Optional<u64> source_view_id, WebView::IsPrivate is_private, Web::HTML::ActivateTab activate_tab)
{
    auto [window, opener] = target_for_new_tab(source_view_id, is_private);
    if (window)
        window->create_new_tab(activate_tab, BrowserWindow::TabLocation::after_opener(opener), view_id);
    else
        new_window({}, configuration_for_new_window(), BrowserWindow::IsPopupWindow::No, is_private, view_id);
}

void Application::open_url_in_new_tab(URL::URL const& url, Web::HTML::ActivateTab activate_tab, Optional<u64> source_view_id, WebView::IsPrivate is_private) const
{
    auto [window, opener] = target_for_new_tab(source_view_id, is_private);
    if (!window) {
        const_cast<Application&>(*this).new_window({ url }, {}, BrowserWindow::IsPopupWindow::No, is_private);
        return;
    }

    window->new_tab_from_url(url, activate_tab, BrowserWindow::TabLocation::after_opener(opener));
}

void Application::open_urls_in_new_tabs(ReadonlySpan<URL::URL> urls) const
{
    if (urls.is_empty())
        return;

    // NB: A new window loads its first tab at once, and the others wait their turn like those of an open window.
    auto* active = active_window_if_any();
    if (!active) {
        active = &const_cast<Application&>(*this).new_window({ urls.first() });
        urls = urls.slice(1);
    }

    auto& window = *active;
    auto deferred_tab_updates = window.tab_widget().defer_tab_updates();
    auto* previous_tab = window.current_tab();
    for (auto const& url : urls) {
        auto location = previous_tab
            ? BrowserWindow::TabLocation::after_tab(*previous_tab)
            : BrowserWindow::TabLocation::end();
        auto& tab = window.create_deferred_tab(url, location);
        background_tab_loader().enqueue(tab);
        previous_tab = &tab;
    }
}

void Application::open_url_in_new_window(URL::URL const& url, WebView::IsPrivate is_private)
{
    new_window({ url }, configuration_for_new_window(), BrowserWindow::IsPopupWindow::No, is_private);
}

void Application::open_navigation_in_new_tab(Web::HTML::PreparedNavigationDescriptor navigation, Web::HTML::ActivateTab activate_tab, Optional<u64> source_view_id, WebView::IsPrivate is_private) const
{
    auto [window, opener] = target_for_new_tab(source_view_id, is_private);
    if (!window) {
        auto url = navigation.url;
        const_cast<Application&>(*this).new_window({ move(url) }, {}, BrowserWindow::IsPopupWindow::No, is_private, {}, ShowWindow::Yes, move(navigation));
        return;
    }

    // NB: Only a plain HTTP(S) GET waits to load in the background, as other navigations may need their source
    //     document, and a session restore or a duplicated tab could not repeat a POST.
    auto can_wait_to_load = navigation.url.scheme().is_one_of("http"sv, "https"sv) && navigation.document_resource.has<Empty>();
    if (activate_tab == Web::HTML::ActivateTab::No && can_wait_to_load) {
        background_tab_loader().enqueue(window->create_deferred_tab(move(navigation), BrowserWindow::TabLocation::after_opener(opener)));
        return;
    }

    auto& tab = window->create_new_tab(activate_tab, BrowserWindow::TabLocation::after_opener(opener));
    window->tab_widget().prepare_hidden_tab_for(tab, navigation.url);
    tab.view().load(move(navigation));
}

void Application::open_navigation_in_new_window(Web::HTML::PreparedNavigationDescriptor navigation, WebView::IsPrivate is_private)
{
    auto url = navigation.url;
    new_window({ move(url) }, configuration_for_new_window(), BrowserWindow::IsPopupWindow::No, is_private, {}, ShowWindow::Yes, move(navigation));
}

void Application::ask_user_for_download_path(ByteString const& file, IPC::Reply<Optional<ByteString>> reply) const
{
    // NB: The suggestion is either an absolute path in the downloads directory or, if there is no such directory, a bare
    //     file name. A dialog given a directory that does not exist suggests the name of that directory for the file.
    auto suggested_path = LexicalPath { file };
    auto directory = suggested_path.is_absolute()
        ? qstring_from_ak_string(suggested_path.dirname())
        : QStandardPaths::writableLocation(QStandardPaths::DownloadLocation);
    if (!QDir { directory }.exists())
        directory = QDir::homePath();

    auto* dialog = new FileDialog(nullptr, "Select save location", directory);
    dialog->setAcceptMode(QFileDialog::AcceptSave);
    dialog->selectFile(qstring_from_ak_string(suggested_path.basename()));

    QObject::connect(dialog, &QDialog::finished, [reply = move(reply), dialog = QPointer { dialog }](auto result) {
        Optional<ByteString> path;
        if (result == QDialog::Accepted && dialog && !dialog->selectedFiles().isEmpty())
            path = ak_byte_string_from_qstring(dialog->selectedFiles().first());
        reply(path);
    });

    dialog->open();
}

static QMessageBox* create_message_box(QMessageBox::Icon icon, StringView text, QWidget* parent)
{
    auto* dialog = new QMessageBox(parent);
    dialog->setStyleSheet(ChromeStyle::panel_button_style_sheet("QPushButton", ":default"));
    dialog->setAttribute(Qt::WA_DeleteOnClose);
    dialog->setWindowTitle(BROWSER_NAME);
    dialog->setIcon(icon);
    dialog->setTextFormat(Qt::PlainText);
    dialog->setText(qstring_from_ak_string(text));
    dialog->addButton(QMessageBox::Ok);
    return dialog;
}

void Application::display_download_confirmation_dialog(StringView download_name, ByteString const& path) const
{
    auto message = MUST(String::formatted("{} saved to: {}", download_name, path));

    auto* dialog = create_message_box(QMessageBox::Information, message, active_window_if_any());

    auto* open_folder_button = dialog->addButton(QMessageBox::Open);
    open_folder_button->setText("Open folder");
    QObject::connect(open_folder_button, &QAbstractButton::clicked, [path_url = QUrl::fromLocalFile(qstring_from_ak_string(LexicalPath { path }.dirname()))] {
        QDesktopServices::openUrl(path_url);
    });

    dialog->open();
}

void Application::display_error_dialog(StringView error_message) const
{
    create_message_box(QMessageBox::Warning, error_message, active_window_if_any())->open();
}

// A system curl that has moved on to another OpenSSL than the one Ladybird was built against. RequestServer then leaves
// curl's TLS configuration alone, so pages still load, but only rebuilding Ladybird brings its own checks back.
void Application::display_openssl_mismatch(String const& curl_openssl_version, String const& linked_openssl_version)
{
    m_openssl_mismatch_awaiting_window = OpenSSLMismatch { curl_openssl_version, linked_openssl_version };
    // Without a window, the next one that opens shows it. Under WebDriver, the warning that the Hub logged has to do.
    if (auto* window = active_window_if_any())
        show_openssl_mismatch_card(*window);
}

void Application::show_openssl_mismatch_card(BrowserWindow& window)
{
    auto mismatch = m_openssl_mismatch_awaiting_window.release_value();

    Vector<PageCard::Button> buttons;
    buttons.append({ "Dismiss", PageCard::ButtonRole::Primary, {} });
    auto text = qformatted(BROWSER_NAME " was built against OpenSSL {}, but your system's curl uses OpenSSL {}. Secure connections work without some of " BROWSER_NAME "'s own checks until " BROWSER_NAME " is rebuilt.",
        mismatch.linked_openssl_version, mismatch.curl_openssl_version);
    window.show_page_card(BrowserWindow::PageCardSlot::RebuildNeeded, "This build of " BROWSER_NAME " is out of date", text, move(buttons));
}

static constexpr auto download_page_url = "https://ladybird.org/download"sv;

// The downloads page has every release, for when Ladybird cannot install one by itself.
MessagePopover::Action Application::go_to_downloads_action()
{
    return { "Go to downloads", [] {
                if (auto url = URL::Parser::basic_parse(download_page_url); url.has_value())
                    Application::the().open_url_in_new_tab(*url, Web::HTML::ActivateTab::Yes, {}, WebView::IsPrivate::No);
            } };
}

#if defined(LADYBIRD_HAS_UPDATE_CHECK)
void Application::display_update_check_result(WebView::UpdateCheckResult::Kind kind, Optional<String> const& version, Optional<URL::URL> const& release_notes, WebView::InstallMethod install_method, bool has_artifact, WebView::UpdateCheckTrigger trigger)
{
    static constexpr auto current_version = BROWSER_VERSION ""sv;

    // A check that the user asked for shows its result in a new window if no window is open. On macOS, the menu bar
    // outlives the last window.
    auto window_for_result = [this]() -> BrowserWindow& {
        if (auto* window = active_window_if_any())
            return *window;
        return open_new_window(WebView::IsPrivate::No);
    };

    // An update that was offered earlier may have been withdrawn since.
    auto withdraw_update_offer = [this] {
        if (m_update_offer.has_value() && m_update_offer->kind != UpdateOffer::Kind::RestartAfterUpdate)
            set_update_offer({});
    };
    auto show_result_with_downloads = [&](QString const& title, QString const& text) {
        window_for_result().toolbar().show_update_check_result_popover(title, text, MessagePopover::Action { "Close", {} }, go_to_downloads_action());
    };

    switch (kind) {
    case WebView::UpdateCheckResult::Kind::UpToDate:
        withdraw_update_offer();
        window_for_result().toolbar().show_update_check_result_popover(BROWSER_NAME " is up to date", qformatted("You're on {}, the newest version.", current_version), {});
        return;
    case WebView::UpdateCheckResult::Kind::NewerThanReleases:
        withdraw_update_offer();
        show_result_with_downloads("Your " BROWSER_NAME " is newer than the latest release", qformatted("You're on {}, and the latest release is {}. You may want to install the latest release instead.", current_version, version.value_or({})));
        return;
    case WebView::UpdateCheckResult::Kind::NoReleaseForSystem:
        withdraw_update_offer();
        show_result_with_downloads("No release of " BROWSER_NAME " for your system", qformatted("You're on {}. The downloads page may have another version that works on your system.", current_version));
        return;
    case WebView::UpdateCheckResult::Kind::DevelopmentBuild:
        window_for_result().toolbar().show_update_check_result_popover("This is a development build", "Development builds of " BROWSER_NAME " do not check for updates.", {});
        return;
    case WebView::UpdateCheckResult::Kind::Failed:
        window_for_result().toolbar().show_update_check_result_popover(BROWSER_NAME " could not check for updates", "Check your internet connection, and try again.", MessagePopover::Action { "Try again", [] { HubConnection::the().async_check_for_updates(WebView::UpdateCheckTrigger::UserInitiated); } });
        return;
    case WebView::UpdateCheckResult::Kind::UpdateAvailable:
        break;
    }

    if (!version.has_value())
        return;

    // Once the system has installed a newer Ladybird in place of this one, restarting is what updates it. Ladybird
    // offered that as soon as it noticed, so an automatic check does not offer it again.
    if (m_installation_replaced) {
        if (trigger != WebView::UpdateCheckTrigger::Automatic)
            offer_restart_after_update(trigger);
        return;
    }

    // A check that finds the same version, still with its artifact, leaves a running or finished download alone.
    auto is_downloading_or_ready = m_update_offer.has_value()
        && first_is_one_of(m_update_offer->kind, UpdateOffer::Kind::DownloadingUpdate, UpdateOffer::Kind::RestartToInstallUpdate);
    if (is_downloading_or_ready && m_update_offer->version == *version && has_artifact) {
        if (trigger != WebView::UpdateCheckTrigger::Automatic)
            show_update_popover(window_for_result());
        return;
    }

    set_update_offer(UpdateOffer { .kind = UpdateOffer::Kind::UpdateAvailable, .version = *version, .release_notes = release_notes, .install_method = install_method, .has_artifact = has_artifact, .is_debug = trigger == WebView::UpdateCheckTrigger::Debug });

    // An automatic check does not open a window for its offer. Windows that open later show it on their update button.
    if (trigger == WebView::UpdateCheckTrigger::Automatic)
        show_automatic_update_offer();
    else
        show_update_popover(window_for_result());
}

void Application::download_update()
{
    if (!m_update_offer.has_value() || m_update_offer->kind != UpdateOffer::Kind::UpdateAvailable)
        return;
    auto offer = *m_update_offer;
    offer.kind = UpdateOffer::Kind::DownloadingUpdate;
    HubConnection::the().async_download_update(offer.version);
    set_update_offer(move(offer));
}

void Application::finish_update_download(String const& version, WebView::UpdateDownloadResult result, ByteString path)
{
    if (!m_update_offer.has_value() || m_update_offer->kind != UpdateOffer::Kind::DownloadingUpdate || m_update_offer->version != version)
        return;

    auto offer = *m_update_offer;
    if (result == WebView::UpdateDownloadResult::Ready) {
        offer.kind = UpdateOffer::Kind::RestartToInstallUpdate;
        offer.artifact_path = move(path);
        set_update_offer(move(offer));
        show_automatic_update_offer();
        return;
    }

    // An update that cannot be verified is not tried again, because it would fail the same way.
    auto can_try_again = result != WebView::UpdateDownloadResult::NotVerified;
    offer.kind = UpdateOffer::Kind::UpdateAvailable;
    offer.has_artifact = can_try_again;
    set_update_offer(move(offer));

    auto* window = active_window_if_any();
    if (!window)
        return;
    if (can_try_again)
        window->toolbar().show_update_check_result_popover(BROWSER_NAME " could not download the update", "Check your internet connection, and try again.", go_to_downloads_action(), { "Try again", [] { Application::the().download_update(); } });
    else
        window->toolbar().show_update_check_result_popover(BROWSER_NAME " could not verify the update", "Download the new version from the " BROWSER_NAME " website instead.", MessagePopover::Action { "Not now", {} }, go_to_downloads_action());
}
#endif

void Application::restart_to_install_update()
{
    if (m_quit_in_progress || !m_update_offer.has_value() || m_update_offer->kind != UpdateOffer::Kind::RestartToInstallUpdate)
        return;

    m_restart = Restart::ByInstaller;
    update_update_buttons();
    quit();
}

// An installer reads the whole download to verify it, so it starts on a worker thread.
void Application::start_update_installer()
{
    if (!m_update_offer.has_value() || m_update_offer->kind != UpdateOffer::Kind::RestartToInstallUpdate) {
        cancel_quit();
        return;
    }

    Threading::ThreadPool::the().submit([run_update_installer = run_update_installer, path = m_update_offer->artifact_path, version = m_update_offer->version, event_loop = Core::EventLoop::current_weak()] {
        auto installer = run_update_installer(path, version);

        auto strong_event_loop = event_loop->take();
        if (!strong_event_loop)
            return;
        strong_event_loop->deferred_invoke([installer = move(installer)] mutable {
            auto& application = Application::the();
            if (application.m_restart != Restart::ByInstaller)
                return;
            if (installer.is_error()) {
                // The installer may be damaged or missing, so the update is offered for download again.
                if (application.m_update_offer.has_value()) {
                    auto offer = *application.m_update_offer;
                    offer.kind = UpdateOffer::Kind::UpdateAvailable;
                    application.set_update_offer(move(offer));
                }
                application.cancel_update_installation(ByteString::formatted("{}", installer.error()));
                return;
            }
            static constexpr auto longest_wait_for_installer = AK::Duration::from_seconds(180);
            application.m_restart_command.installer = installer.release_value();
            application.wait_for_update_installer(MonotonicTime::now() + longest_wait_for_installer);
        });
    });
}

void Application::wait_for_update_installer(MonotonicTime deadline)
{
    if (!m_restart_command.installer.has_value())
        return;
    if (m_restart_command.installer->has_ended()) {
        cancel_update_installation("The installer ended before it could install the update"sv);
        return;
    }
    if (m_restart_command.installer->waits_for_browser_to_end()) {
        // The windows stayed usable while the installer started.
        if (!ask_windows_yet_to_agree_to_quit(true))
            finish_quit();
        return;
    }
    if (MonotonicTime::now() >= deadline) {
        cancel_update_installation("The installer did not get ready in time"sv);
        return;
    }

    static constexpr int milliseconds_between_checks = 100;
    QTimer::singleShot(milliseconds_between_checks, m_application.ptr(), [this, deadline] {
        wait_for_update_installer(deadline);
    });
}

void Application::cancel_update_installation(StringView reason)
{
    warnln("Unable to install the update: {}", reason);
    cancel_quit();
    if (auto* window = active_window_if_any())
        window->toolbar().show_update_check_result_popover("The update was not installed", "You can keep using this version of " BROWSER_NAME ", and update later.", go_to_downloads_action());
}

#if defined(AK_OS_LINUX)
void Application::watch_for_replaced_installation()
{
    if (!WebView::is_installed_as_native_package())
        return;
    // /proc/self/exe stays the file that this process runs, even once another one took its place at its path.
    auto running = Core::System::stat("/proc/self/exe"sv);
    auto watcher = Core::FileWatcher::create();
    if (running.is_error() || watcher.is_error())
        return;

    auto notice_replacement = [this, device = running.value().st_dev, inode = running.value().st_ino] {
        auto executable = Core::System::stat(m_restart_command.executable);
        if (m_installation_replaced || executable.is_error() || (executable.value().st_dev == device && executable.value().st_ino == inode))
            return;
        m_installation_replaced = true;
        offer_restart_after_update(WebView::UpdateCheckTrigger::Automatic);
    };

    // A package manager either renames the new executable over the old one, or removes the old one before it writes the
    // new one. Both take a link away from the file that this process started from, which changes its metadata.
    m_installation_watcher = watcher.release_value();
    m_installation_watcher->on_change = [notice_replacement](auto const&) { notice_replacement(); };
    if (auto result = m_installation_watcher->add_watch(m_restart_command.executable, Core::FileWatcherEvent::Type::MetadataModified); result.is_error()) {
        m_installation_watcher = nullptr;
        return;
    }

    // An update that finished before the watch began is offered once Ladybird has opened its windows.
    Core::deferred_invoke(move(notice_replacement));
}

#endif

void Application::offer_restart_after_update(WebView::UpdateCheckTrigger trigger)
{
    // Without the path of its executable, Ladybird could quit but not start again.
    if (m_restart_command.executable.is_empty())
        return;

    set_update_offer(UpdateOffer { .kind = UpdateOffer::Kind::RestartAfterUpdate, .version = {}, .release_notes = {}, .install_method = {}, .is_debug = false });
    if (trigger == WebView::UpdateCheckTrigger::Automatic)
        show_automatic_update_offer();
    else if (auto* window = active_window_if_any())
        show_update_popover(*window);
}

void Application::show_automatic_update_offer()
{
    auto* window = active_window_if_any();
    if (!window)
        return;
    if (!is_active()) {
        alert(*window);
        return;
    }
    if (window->isActiveWindow())
        show_update_popover(*window);
}

Optional<QString> Application::update_button_label() const
{
    if (!m_update_offer.has_value())
        return {};
    switch (m_update_offer->kind) {
    case UpdateOffer::Kind::UpdateAvailable:
        return "Update";
    case UpdateOffer::Kind::DownloadingUpdate:
        return "Downloading update";
    case UpdateOffer::Kind::RestartToInstallUpdate:
        if (m_restart == Restart::ByInstaller)
            return "Starting update…";
        return "Restart to update";
    case UpdateOffer::Kind::RestartAfterUpdate:
        return "Restart to update";
    }
    VERIFY_NOT_REACHED();
}

// Every window shows the update button while there is an offer. A popover of an offer that changed would act on the old
// one, so the windows close their update popovers.
void Application::set_update_offer(Optional<UpdateOffer> offer)
{
    m_update_offer = move(offer);
    update_update_buttons();
}

void Application::update_update_buttons()
{
    auto label = update_button_label();
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (auto* window = as_if<BrowserWindow>(widget))
            window->toolbar().set_update_button(label, is_update_button_enabled());
    }
}

void Application::show_update_popover(BrowserWindow& window)
{
    if (!m_update_offer.has_value())
        return;
    auto& toolbar = window.toolbar();

    if (first_is_one_of(m_update_offer->kind, UpdateOffer::Kind::RestartAfterUpdate, UpdateOffer::Kind::RestartToInstallUpdate)) {
        // A temporary profile is gone once Ladybird quits, and its windows and tabs with it. A session that could not be
        // saved, as when its database would not open, is gone as well.
        auto reopens = !m_profile_is_temporary && m_session_store && m_session_store->is_persistent();
        auto text = reopens ? "Restart " BROWSER_NAME " to use the new version. Your windows and tabs will reopen, except private ones."_string : "Restart " BROWSER_NAME " to use the new version."_string;
        QString title = BROWSER_NAME " was updated";
        MessagePopover::Action restart { "Restart", [] { Application::the().restart(); } };
        if (m_update_offer->kind == UpdateOffer::Kind::RestartToInstallUpdate) {
            title = qformatted(BROWSER_NAME " {} is ready to install", m_update_offer->version);
            restart.on_click = [] { Application::the().restart_to_install_update(); };
        }
        toolbar.show_update_popover(title, qstring_from_ak_string(text), {}, MessagePopover::Action { "Not now", {} }, move(restart));
        return;
    }

    if (m_update_offer->kind == UpdateOffer::Kind::DownloadingUpdate) {
        toolbar.show_update_popover(qformatted("Downloading " BROWSER_NAME " {}", m_update_offer->version), "You can restart to update once the download is done.", {}, {}, { "OK", {} });
        return;
    }

#if defined(LADYBIRD_HAS_UPDATE_CHECK)
    static constexpr auto current_version = BROWSER_VERSION ""sv;
    auto const& offer = *m_update_offer;
    auto open_url = [](Optional<URL::URL> url) {
        return [url = move(url)] {
            if (url.has_value())
                Application::the().open_url_in_new_tab(*url, Web::HTML::ActivateTab::Yes, {}, WebView::IsPrivate::No);
        };
    };

    // A release without a link to its release notes has them on its release page on GitHub.
    auto release_notes_url = offer.release_notes.has_value() ? offer.release_notes : URL::Parser::basic_parse(WebView::release_page_url(offer.version));
    Optional<MessagePopover::Action> release_notes = MessagePopover::Action { "Release notes", open_url(move(release_notes_url)) };
    // A version skipped for the debug action would also be skipped when it is offered for real.
    MessagePopover::Action skip { "Skip version", [version = offer.version, is_debug = offer.is_debug] {
                                     if (!is_debug)
                                         HubConnection::the().async_skip_update_version(version);
                                     Application::the().set_update_offer({});
                                 } };

    auto text = qformatted("You're on {}.", current_version);
    MessagePopover::Action primary { "Download", open_url(URL::Parser::basic_parse(download_page_url)) };
    if (WebView::updates_from_repository(offer.install_method)) {
        text = qformatted("You're on {}. Your system's software updater can install it, or you can get it from the downloads page.", current_version);
        primary = go_to_downloads_action();
    }
    if (first_is_one_of(offer.install_method, WebView::InstallMethod::AppImage, WebView::InstallMethod::Installer) && offer.has_artifact)
        primary = { "Install update", [] { Application::the().download_update(); } };
#    if defined(LADYBIRD_HAS_SPARKLE)
    if (offer.install_method == WebView::InstallMethod::AppBundle) {
        primary = { "Install update", [is_debug = offer.is_debug] {
                       Application::the().set_update_offer({});
                       auto* software_updater = Application::the().software_updater();
                       if (!software_updater)
                           return;
                       if (is_debug)
                           software_updater->install_latest_version();
                       else
                           software_updater->install_update();
                   } };
    }
#    endif
    toolbar.show_update_popover(qformatted(BROWSER_NAME " {} is available", offer.version), text, move(release_notes), move(skip), move(primary));
#endif
}

void Application::restart()
{
    m_restart = Restart::ByLadybird;
    quit();
}

Optional<Application::RestartCommand> Application::take_restart_command()
{
    if (m_restart == Restart::None || (m_restart == Restart::ByLadybird && m_restart_command.executable.is_empty()))
        return {};
    auto command = move(m_restart_command);
    command.relaunched_by_updater = first_is_one_of(m_restart, Restart::ByUpdater, Restart::ByInstaller);
    if (command.installer.has_value() && command.installer->executable_to_start.has_value()) {
        command.executable = command.installer->executable_to_start.release_value();
        command.relaunched_by_updater = false;
    }
    return command;
}

// A restarted browser must start only once the Hub of this one is gone, as it would otherwise hand itself over to that
// Hub. The Hub ends once the Application has closed the connection to it. An updater relaunches Ladybird by itself once
// this process has ended, so this process ends only after the Hub has.
ErrorOr<void> Application::RestartCommand::run()
{
    if (hub.has_value()) {
#if !defined(AK_OS_WINDOWS)
        // NB: The new browser needs the profile, which the Hub has until it ends. A Hub that does not end by itself
        //     would keep us waiting with no window to show for it, so it is ended then.
        static constexpr auto time_for_hub_to_end = AK::Duration::from_seconds(10);
        auto deadline = MonotonicTime::now() + time_for_hub_to_end;
        for (;;) {
            int status = 0;
            auto result = waitpid(hub->pid(), &status, WNOHANG);
            if (result == hub->pid() || (result < 0 && errno != EINTR))
                break;
            if (MonotonicTime::now() >= deadline) {
                (void)hub->terminate(Core::Process::TerminationMode::Forceful);
                TRY(hub->wait_for_termination());
                break;
            }
            usleep(10'000);
        }
#else
        static constexpr DWORD milliseconds_for_hub_to_end = 10'000;
        if (WaitForSingleObject(hub->handle().native(), milliseconds_for_hub_to_end) == WAIT_TIMEOUT)
            (void)hub->terminate(Core::Process::TerminationMode::Forceful);
        TRY(hub->wait_for_termination());
#endif
    }
    if (!relaunched_by_updater)
        TRY(Core::Process::spawn({ .executable = executable, .arguments = arguments }));
    return {};
}

void Application::open_file(String const& path) const
{
    QDesktopServices::openUrl(QUrl::fromLocalFile(qstring_from_ak_string(path)));
}

void Application::resolve_external_url_handler(URL::URL const& url, WebView::ExternalURLHandlerCallback callback) const
{
    if (external_url_handler_resolver_for_testing) {
        external_url_handler_resolver_for_testing(url, move(callback));
        return;
    }
#if defined(AK_OS_LINUX)
    Ladybird::resolve_external_url_handler(url, ak_string_from_qstring(QGuiApplication::desktopFileName()), move(callback));
#elif defined(AK_OS_MACOS) || defined(AK_OS_WINDOWS)
    Ladybird::resolve_external_url_handler(url, move(callback));
#else
    (void)url;
    callback(nullptr);
#endif
}

static QClipboard::Mode clipboard_mode(QClipboard const& clipboard, Application::ClipboardType type)
{
    switch (type) {
    case WebView::Application::ClipboardType::Text:
        return QClipboard::Clipboard;
    case WebView::Application::ClipboardType::Selection:
        return clipboard.supportsSelection() ? QClipboard::Selection : QClipboard::Clipboard;
    }
    VERIFY_NOT_REACHED();
}

bool Application::supports_clipboard_type(ClipboardType type) const
{
    switch (type) {
    case WebView::Application::ClipboardType::Text:
        return true;
    case WebView::Application::ClipboardType::Selection:
        return QGuiApplication::clipboard()->supportsSelection();
    }
    VERIFY_NOT_REACHED();
}

Utf16String Application::clipboard_text(ClipboardType type) const
{
    auto const* clipboard = QGuiApplication::clipboard();
    auto mode = clipboard_mode(*clipboard, type);

    return utf16_string_from_qstring(clipboard->text(mode));
}

void Application::set_clipboard_text(String text, ClipboardType type)
{
    auto* clipboard = QGuiApplication::clipboard();
    auto mode = clipboard_mode(*clipboard, type);

    clipboard->setText(qstring_from_ak_string(text), mode);
}

Web::Clipboard::SystemClipboardItem Application::clipboard_item() const
{
    auto const* mime_data = QGuiApplication::clipboard()->mimeData();
    if (!mime_data)
        return {};
    return clipboard_item_from_mime_data(*mime_data);
}

// QStringDecoder holds on to a character its input ends partway through, as if more input were to come, rather than
// taking it as an error, and it has no call that finishes the input. So this reads whether a character was left over.
class FinishingStringDecoder final : public QStringDecoder {
public:
    using QStringDecoder::QStringDecoder;

    bool ends_partway_through_a_character() const { return state.remainingChars != 0; }
};

static ByteString read_plain_text_from_mime_data(QMimeData const& mime_data, QStringList const& formats)
{
    // On Wayland, Qt lists "text/plain;charset=utf-8" as "text/plain", but still answers the exact request.
    auto const utf8_format = QStringLiteral("text/plain;charset=utf-8");
    Optional<ByteString> invalid_utf8_text;
    auto read_utf8_text = [&](QString const& format) -> Optional<ByteString> {
        auto data = mime_data.data(format);
        if (data.isEmpty())
            return {};
        auto text = ak_byte_string_from_qbytearray(data);
        if (Utf8View { text.view() }.validate(AllowLonelySurrogates::No))
            return text;
        if (!invalid_utf8_text.has_value())
            invalid_utf8_text = move(text);
        return {};
    };
    if (auto text = read_utf8_text(utf8_format); text.has_value())
        return text.release_value();

    struct EncodedText {
        QString format;
        String charset;
    };
    Vector<EncodedText> other_charsets;
    QStringList unspecified_charsets;
    for (auto const& format : formats) {
        if (format == utf8_format)
            continue;
        auto type = Web::MimeSniff::MimeType::parse(ak_string_from_qstring(format));
        if (!type.has_value() || type->essence() != "text/plain"sv)
            continue;

        auto charset = type->parameters().get("charset"sv);
        if (!charset.has_value()) {
            unspecified_charsets.append(format);
        } else if (charset->equals_ignoring_ascii_case("utf-8"sv)) {
            if (auto text = read_utf8_text(format); text.has_value())
                return text.release_value();
        } else {
            other_charsets.append({ format, *charset });
        }
    }

    if (formats.contains("UTF8_STRING")) {
        if (auto text = read_utf8_text(QStringLiteral("UTF8_STRING")); text.has_value())
            return text.release_value();
    }

    for (auto const& [format, charset] : other_charsets) {
        FinishingStringDecoder decoder(charset.to_byte_string().characters());
        if (!decoder.isValid())
            continue;
        QString text = decoder.decode(mime_data.data(format));
        if (!text.isEmpty() && !decoder.hasError() && !decoder.ends_partway_through_a_character())
            return ak_byte_string_from_qstring(text);
    }

    for (auto const& format : unspecified_charsets) {
        if (auto data = mime_data.data(format); !data.isEmpty())
            return ak_byte_string_from_qbytearray(data);
    }
    return invalid_utf8_text.value_or({});
}

Web::Clipboard::SystemClipboardItem clipboard_item_from_mime_data(QMimeData const& mime_data)
{
    Vector<Web::Clipboard::SystemClipboardRepresentation> representations;

    if (mime_data.hasUrls()) {
        QMimeDatabase mime_database;

        for (auto const& url : mime_data.urls()) {
            if (!url.isLocalFile())
                continue;

            auto file_path = url.toLocalFile();

            if (auto file = WebView::create_selected_file(ak_byte_string_from_qstring(file_path)); file.is_error()) {
                warnln("Unable to open clipboard file {}: {}", file_path, file.error());
            } else {
                auto mime_type = mime_database.mimeTypeForFile(file_path);
                representations.empend(ak_string_from_qstring(mime_type.name()), file.release_value());
            }
        }
    }

    if (representations.is_empty()) {
        bool read_plain_text = false;

        auto const formats = mime_data.formats();
        for (auto const& format : formats) {
            auto mime_type = ak_string_from_qstring(format);
            if (mime_type == "text/uri-list"sv)
                continue;

            // Qt can expose X11 selection targets such as SAVE_TARGETS alongside MIME types. These are clipboard
            // protocol requests, not pasteable data, and reading them can block until Qt's Wayland pipe times out.
            auto parsed_mime_type = Web::MimeSniff::MimeType::parse(mime_type);
            if (mime_type == "UTF8_STRING"sv || (parsed_mime_type.has_value() && parsed_mime_type->essence() == "text/plain"sv)) {
                if (!exchange(read_plain_text, true))
                    representations.empend("text/plain"_string, read_plain_text_from_mime_data(mime_data, formats));
                continue;
            }
            if (!parsed_mime_type.has_value())
                continue;

            // Keep unsupported names so an async read still asks for confirmation when no format is supported.
            // An extra name tells is_clipboard_data_written_by() that the offer isn't the page's own clipboard write.
            ByteString data;
            if (parsed_mime_type->essence().is_one_of("text/html"sv, "image/png"sv, Web::Clipboard::web_custom_data_format))
                data = ak_byte_string_from_qbytearray(mime_data.data(format));
            representations.empend(move(mime_type), move(data));
        }
    }

    return { move(representations) };
}

void Application::insert_clipboard_item(Web::Clipboard::SystemClipboardItem item)
{
    auto* mime_data = new QMimeData();
    for (auto const& entry : item.system_clipboard_representations) {
        if (auto const* data = entry.data.get_pointer<ByteString>())
            mime_data->setData(qstring_from_ak_string(entry.name), qbytearray_from_ak_string(*data));
    }

    auto* clipboard = QGuiApplication::clipboard();
    clipboard->setMimeData(mime_data);
}

bool Application::supports_system_menu_bar() const
{
    return show_menu_bar_option_available();
}

void Application::set_active_window(BrowserWindow& window)
{
    m_active_window = &window;
    // The sidebar's menu item tells the active window's state.
    update_vertical_tabs_action();
}

void Application::update_tabs_display() const
{
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (auto* window = as_if<BrowserWindow>(widget))
            window->update_tabs_display();
    }
    update_vertical_tabs_action();
}

void Application::rebuild_bookmarks_menu() const
{
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (auto* window = as_if<BrowserWindow>(widget))
            window->rebuild_bookmarks_menu();
    }
}

void Application::show_bookmark_context_menu(Gfx::IntPoint content_position, Optional<WebView::BookmarkItem const&> item, Optional<String const&> target_folder_id, Optional<String const&> parent_folder_id)
{
    if (auto* active_tab = this->active_tab(); active_tab && m_active_window) {
        auto position = active_tab->view().mapToGlobal(QPoint { content_position.x(), content_position.y() });
        m_active_window->bookmarks_bar().show_context_menu(position, item, target_folder_id, parent_folder_id);
    }
}

void Application::show_bookmark_context_menu_for_items(Gfx::IntPoint content_position, ReadonlySpan<String> item_ids, Function<void()> on_move, Function<void()> on_delete)
{
    if (auto* active_tab = this->active_tab(); active_tab && m_active_window) {
        auto position = active_tab->view().mapToGlobal(QPoint { content_position.x(), content_position.y() });
        m_active_window->bookmarks_bar().show_context_menu_for_items(position, item_ids, move(on_move), move(on_delete));
    }
}

static NonnullRefPtr<Application::BookmarkPromise> display_add_or_edit_bookmark_dialog(
    QWidget* parent,
    BookmarkDialog::Type dialog_type,
    Optional<URL::URL const&> current_url,
    Optional<String const&> current_title,
    Optional<String const&> selected_folder_id = {})
{
    auto const& folders = Application::bookmark_store().root_items();

    auto* dialog = new BookmarkDialog(parent, dialog_type, current_url, current_title, selected_folder_id, folders);
    auto promise = Application::BookmarkPromise::construct();

    QObject::connect(dialog, &QDialog::finished, [promise, dialog = QPointer { dialog }](auto result) {
        if (result != QDialog::Accepted || !dialog) {
            promise->reject(Error::from_errno(ECANCELED));
            return;
        }

        auto url = WebView::sanitize_url(ak_string_from_qstring(dialog->url()));
        if (!url.has_value()) {
            promise->reject(Error::from_errno(EINVAL));
            return;
        }

        Optional<String> title;
        if (auto title_text = ak_string_from_qstring(dialog->title()); !title_text.is_empty())
            title = move(title_text);

        Optional<String> target_folder_id;
        if (auto target_folder_id_text = ak_string_from_qstring(dialog->selected_folder_id()); !target_folder_id_text.is_empty())
            target_folder_id = move(target_folder_id_text);

        promise->resolve(Application::BookmarkDialogResult {
            .data = WebView::BookmarkItem::Bookmark {
                .url = url.release_value(),
                .title = move(title),
                .favicon_hash = {},
            },
            .target_folder_id = move(target_folder_id),
        });
    });

    dialog->present();
    return promise;
}

NonnullRefPtr<Application::BookmarkPromise> Application::display_add_bookmark_dialog(Optional<String const&> target_folder_id) const
{
    Optional<URL::URL> current_url;
    Optional<String> current_title;

    if (auto* tab = active_tab(); tab && tab->is_loaded()) {
        auto const& view = tab->view();
        current_url = view.displayed_url();
        current_title = view.title().to_utf8();
    }

    return display_add_or_edit_bookmark_dialog(active_tab(), BookmarkDialog::Type::AddBookmark, current_url, current_title, target_folder_id);
}

NonnullRefPtr<Application::BookmarkPromise> Application::display_edit_bookmark_dialog(WebView::BookmarkItem const& current_bookmark, Optional<String const&> parent_folder_id) const
{
    return display_add_or_edit_bookmark_dialog(active_tab(), BookmarkDialog::Type::EditBookmark, current_bookmark.bookmark().url, current_bookmark.bookmark().title, parent_folder_id);
}

static NonnullRefPtr<Application::BookmarkPromise> display_add_or_edit_bookmark_folder_dialog(
    QWidget* parent,
    BookmarkDialog::Type dialog_type,
    Optional<String const&> current_title,
    Optional<String const&> selected_folder_id,
    Optional<String const&> excluded_folder_id = {})
{
    auto* dialog = new BookmarkDialog(parent, dialog_type, {}, current_title, selected_folder_id, Application::bookmark_store().root_items(), excluded_folder_id);
    auto promise = Application::BookmarkPromise::construct();

    QObject::connect(dialog, &QDialog::finished, [promise, dialog = QPointer { dialog }](auto result) {
        if (result != QDialog::Accepted || !dialog) {
            promise->reject(Error::from_errno(ECANCELED));
            return;
        }

        Optional<String> title;
        if (auto title_text = ak_string_from_qstring(dialog->title()); !title_text.is_empty())
            title = move(title_text);

        Optional<String> target_folder_id;
        if (auto target_folder_id_text = ak_string_from_qstring(dialog->selected_folder_id()); !target_folder_id_text.is_empty())
            target_folder_id = move(target_folder_id_text);

        promise->resolve(Application::BookmarkDialogResult {
            .data = WebView::BookmarkItem::Folder {
                .title = move(title),
                .children = {},
            },
            .target_folder_id = move(target_folder_id),
        });
    });

    dialog->present();
    return promise;
}

NonnullRefPtr<Application::BookmarkPromise> Application::display_add_bookmark_folder_dialog(Optional<String const&> default_title, Optional<String const&> target_folder_id) const
{
    return display_add_or_edit_bookmark_folder_dialog(active_tab(), BookmarkDialog::Type::AddFolder, default_title, target_folder_id);
}

NonnullRefPtr<Application::BookmarkPromise> Application::display_edit_bookmark_folder_dialog(WebView::BookmarkItem const& current_folder, Optional<String const&> parent_folder_id) const
{
    return display_add_or_edit_bookmark_folder_dialog(active_tab(), BookmarkDialog::Type::EditFolder, current_folder.folder().title, parent_folder_id, current_folder.id);
}

WebView::NotificationBackend& Application::notification_backend()
{
    if (m_notification_backend)
        return *m_notification_backend;

    m_notification_backend = create_notification_backend();
    if (!m_notification_backend)
        m_notification_backend = make<WebView::NoOpNotificationBackend>();
    m_notification_backend->on_shown = [](u64 id) {
        if (auto* hub = HubConnection::the_if_connected())
            hub->async_notification_shown(id);
    };
    m_notification_backend->on_failed = [](u64 id) {
        if (auto* hub = HubConnection::the_if_connected())
            hub->async_notification_failed(id);
    };
    m_notification_backend->on_clicked = [](u64 id) {
        if (auto* hub = HubConnection::the_if_connected())
            hub->async_notification_clicked(id);
    };
    m_notification_backend->on_closed = [](u64 id, WebView::NotificationBackend::ByUser by_user) {
        if (auto* hub = HubConnection::the_if_connected())
            hub->async_notification_closed(id, by_user == WebView::NotificationBackend::ByUser::Yes);
    };
    return *m_notification_backend;
}

void Application::resolve_external_url_handler_for_hub(URL::URL const& url, IPC::Reply<Optional<u64>, String, bool> reply)
{
    resolve_external_url_handler(url, [this, reply = move(reply)](RefPtr<WebView::ExternalURLHandler> handler) {
        if (!handler) {
            reply(Optional<u64> {}, String {}, false);
            return;
        }
        auto handler_id = m_next_external_url_handler_id++;
        auto application_name = handler->application_name();
        auto is_ladybird = handler->is_ladybird();
        m_external_url_handlers.set(handler_id, handler.release_nonnull());
        reply(handler_id, move(application_name), is_ladybird);
    });
}

void Application::launch_external_url(u64 handler_id, URL::URL const& url, IPC::Reply<bool> reply)
{
    auto handler = m_external_url_handlers.get(handler_id);
    if (!handler.has_value()) {
        reply(false);
        return;
    }
    (*handler)->launch(url, move(reply));
}

void Application::release_external_url_handler(u64 handler_id)
{
    m_external_url_handlers.remove(handler_id);
}

void Application::report_active_view() const
{
    if (m_bookmarks)
        m_bookmarks->update_toggle_bookmark_action();

    update_actions_for_active_view();

    auto* hub = HubConnection::the_if_connected();
    if (!hub)
        return;

    auto* tab = active_tab();
    hub->async_active_view_changed(tab && tab->is_loaded() ? Optional<u64> { tab->view().view_id() } : Optional<u64> {});
}

void Application::did_enable_devtools(u16 port)
{
    m_devtools_port = port;
    update_allow_remote_debugging_action(true);
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (auto* window = as_if<BrowserWindow>(widget))
            window->on_devtools_enabled();
    }
}

void Application::did_disable_devtools()
{
    m_devtools_port = {};
    update_allow_remote_debugging_action(false);
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (auto* window = as_if<BrowserWindow>(widget))
            window->on_devtools_disabled();
    }
}

URL::URL Application::new_bug_report_url() const
{
    return WebView::new_bug_report_url({
        .disable_sandbox = browser_options().disable_sandbox,
        .gpu_painting_enabled = m_gpu_painting_enabled,
    });
}

void Application::did_change_gpu_painting(bool enabled)
{
    m_gpu_painting_enabled = enabled;
    update_cpu_painting_bars();
}

void Application::dismiss_cpu_painting_bar()
{
    m_cpu_painting_bar_dismissed = true;
    update_cpu_painting_bars();
}

void Application::update_cpu_painting_bars() const
{
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (auto* window = as_if<BrowserWindow>(widget))
            window->tab_widget().update_cpu_painting_bar();
    }
}

void Application::on_recently_closed_entries_changed() const
{
    update_reopen_recently_closed_actions();
    // NB: Only the closed tabs outside private windows are told of, as only those are given to extensions.
    // NB: The Hub may be gone by the time a window or tab closes during shutdown.
    if (auto* hub = HubConnection::the_if_connected())
        hub->async_closed_sessions_changed();
}

}
