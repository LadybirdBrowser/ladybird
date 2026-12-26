/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <UI/Qt/SystemIdleTime.h>

#if defined(AK_OS_LINUX)
#    include <QDBusConnection>
#    include <QDBusMessage>
#    include <QDBusPendingCallWatcher>
#    include <QDBusPendingReply>
#    include <QGuiApplication>
#    ifdef LADYBIRD_HAS_XSCREENSAVER
#        include <X11/extensions/scrnsaver.h>
#    endif
#elif defined(AK_OS_MACOS)
#    include <CoreGraphics/CGEventSource.h>
#elif defined(AK_OS_WINDOWS)
#    include <AK/Windows.h>
#endif

namespace Ladybird {

// Use desktop-wide input. A user working in another application is still active.
void query_system_idle_seconds(Function<void(u64)> done)
{
#if defined(AK_OS_LINUX)
#    ifdef LADYBIRD_HAS_XSCREENSAVER
    if (auto* x11 = qGuiApp->nativeInterface<QNativeInterface::QX11Application>()) {
        auto* display = x11->display();
        XScreenSaverInfo info {};
        int event_base, error_base;
        if (XScreenSaverQueryExtension(display, &event_base, &error_base) && XScreenSaverQueryInfo(display, DefaultRootWindow(display), &info))
            return done(info.idle / 1000);
    }
#    endif
    // On GNOME's Wayland desktop the compositor can report the idle time in milliseconds.
    auto message = QDBusMessage::createMethodCall("org.gnome.Mutter.IdleMonitor", "/org/gnome/Mutter/IdleMonitor/Core", "org.gnome.Mutter.IdleMonitor", "GetIdletime");
    message.setAutoStartService(false);
    auto* watcher = new QDBusPendingCallWatcher(QDBusConnection::sessionBus().asyncCall(message, 1000), qGuiApp);
    QObject::connect(watcher, &QDBusPendingCallWatcher::finished, qGuiApp, [done = move(done)](QDBusPendingCallWatcher* watcher) {
        QDBusPendingReply<qulonglong> reply = *watcher;
        watcher->deleteLater();
        done(reply.isError() ? 0 : reply.value() / 1000);
    });
#elif defined(AK_OS_MACOS)
    auto seconds = CGEventSourceSecondsSinceLastEventType(kCGEventSourceStateCombinedSessionState, kCGAnyInputEventType);
    done(seconds > 0 ? static_cast<u64>(seconds) : 0);
#elif defined(AK_OS_WINDOWS)
    LASTINPUTINFO info { sizeof(LASTINPUTINFO), 0 };
    done(GetLastInputInfo(&info) ? (GetTickCount() - info.dwTime) / 1000 : 0);
#else
    done(0);
#endif
}

}
